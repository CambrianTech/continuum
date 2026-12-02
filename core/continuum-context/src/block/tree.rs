//! Blocks of blocks (UNIFIED-PAGING.md, "Blocks of blocks: a tree"; Joel, 2026-12-02: "Usually it's trees so like
//! blocks of blocks of blocks. That's how information works everywhere"). A block's children are blocks, in order: a
//! file's spans under its file, files under their directory, under her activity, under her. A child is shared by `Arc`,
//! so one file read by several minds is one block under each of their parents (a DAG), and it lives while any parent
//! holds it. Each parent keeps how often each child is read in the frames the parent is active: that is the
//! prediction context ("it gives the prediction context"), learned on the shared block for every mind that reaches it.
//! An expectation told to a parent goes down to its children weighted by those rates; a new child starts at its
//! siblings' mean, so a block with no history is predicted by where it lives.

use std::collections::HashSet;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::history::Cost;
use super::reads::FormKind;
use super::worth::Worth;
use super::MemoryBlock;
use crate::cause::ElementId;

/// A child and how it has been read while under this parent.
struct Child {
    block: Arc<MemoryBlock>,
    /// The parent's active frames when it was adopted: its rate counts only what came after.
    adopted_at: u64,
    /// Distinct parent-active frames it was read in, and the last one.
    read_frames: u64,
    last: Option<u64>,
}

/// What a parent holds: its children in order, and the frames any of them was read in.
#[derive(Default)]
pub(crate) struct Children {
    list: Vec<Child>,
    active: u64,
    last_active: Option<u64>,
}

/// A prediction a parent passed down: the frame, and how likely the read is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Predicted {
    pub frame: u64,
    pub likely: f64,
}

/// The tree's per-block state: its parents (weak: a parent holds its children, never the reverse), its children, and
/// what its parents predicted for each form.
#[derive(Default)]
pub(crate) struct Tree {
    parents: Mutex<Vec<Weak<MemoryBlock>>>,
    children: Mutex<Children>,
    predicted: Mutex<[Option<Predicted>; 3]>,
}

impl Children {
    /// The likelihood each child is read when this parent is: its own rate, pulled toward its siblings' mean by one
    /// frame of evidence, so a child with no frames yet gets the mean.
    fn likelihoods(&self) -> Vec<(Arc<MemoryBlock>, f64)> {
        let rate = |child: &Child| {
            let seen = self.active - child.adopted_at;
            (seen > 0).then(|| child.read_frames as f64 / seen as f64)
        };
        let known: Vec<f64> = self.list.iter().filter_map(rate).collect();
        let mean = match known.len() {
            0 => 0.0, // nothing under this parent was ever read: it predicts nothing
            n => known.iter().sum::<f64>() / n as f64,
        };
        self.list
            .iter()
            .map(|child| {
                let seen = (self.active - child.adopted_at) as f64;
                (Arc::clone(&child.block), (child.read_frames as f64 + mean) / (seen + 1.0))
            })
            .collect()
    }
}

impl MemoryBlock {
    /// Hold `child` last among its children: it lives while this block holds it, and its reads now teach this block.
    pub fn adopt(&self, child: Arc<MemoryBlock>) {
        child.tree.parents.lock().push(Weak::clone(&self.me));
        let mut children = self.tree.children.lock();
        let adopted_at = children.active;
        children.list.push(Child { block: child, adopted_at, read_frames: 0, last: None });
    }

    /// Let go of the child `id`: it dies unless another parent or holder keeps it.
    pub fn let_go(&self, id: ElementId) -> Option<Arc<MemoryBlock>> {
        let child = {
            let mut children = self.tree.children.lock();
            let at = children.list.iter().position(|child| child.block.id() == id)?;
            children.list.remove(at).block
        };
        child.tree.parents.lock().retain(|parent| !Weak::ptr_eq(parent, &self.me));
        Some(child)
    }

    /// The last frame a child of it was read in.
    pub(crate) fn last_child_read(&self) -> Option<u64> {
        self.tree.children.lock().last_active
    }

    /// Its children in order.
    pub fn children(&self) -> Vec<Arc<MemoryBlock>> {
        self.tree.children.lock().list.iter().map(|child| Arc::clone(&child.block)).collect()
    }

    /// One of its children was read in `frame`: count it, and tell its own parents it was active.
    fn child_read(&self, id: ElementId, frame: u64) {
        {
            let mut children = self.tree.children.lock();
            if children.last_active.is_none_or(|last| frame > last) {
                children.active += 1;
                children.last_active = Some(frame);
            }
            if let Some(child) = children.list.iter_mut().find(|child| child.block.id() == id) {
                if child.last.is_none_or(|last| frame > last) {
                    child.read_frames += 1;
                    child.last = Some(frame);
                }
            }
        }
        self.tell_parents(frame);
    }

    /// It was read in `frame`: every parent learns it.
    pub(crate) fn tell_parents(&self, frame: u64) {
        let parents: Vec<Arc<MemoryBlock>> = self.tree.parents.lock().iter().filter_map(Weak::upgrade).collect();
        for parent in parents {
            parent.child_read(self.id(), frame);
        }
    }

    /// Pass an expectation of `form` in `frame`, `likely` to happen here, down to the children by how they are read
    /// with this block. A shared child keeps the strongest prediction it is given.
    pub(crate) fn predict_children(&self, form: FormKind, frame: u64, likely: f64) {
        let likelihoods = self.tree.children.lock().likelihoods();
        for (child, rate) in likelihoods {
            let passed = likely * rate;
            if passed > 0.0 && child.predicted(form, Predicted { frame, likely: passed }) {
                child.predict_children(form, frame, passed);
            }
        }
    }

    /// Take a prediction if it is stronger, or as strong and sooner, than the one held; whether it was taken.
    fn predicted(&self, form: FormKind, offer: Predicted) -> bool {
        let mut held = self.tree.predicted.lock();
        let slot = &mut held[form.slot()];
        let better = slot.is_none_or(|now| offer.likely > now.likely || (offer.likely == now.likely && offer.frame < now.frame));
        if better {
            *slot = Some(offer);
        }
        better
    }

    /// A read of `form` in `frame` meets any prediction due by then.
    pub(crate) fn spend_prediction(&self, form: FormKind, frame: u64) {
        let mut held = self.tree.predicted.lock();
        if held[form.slot()].is_some_and(|predicted| predicted.frame <= frame) {
            held[form.slot()] = None;
        }
    }

    /// What its parents predicted for `form`.
    pub fn prediction(&self, form: FormKind) -> Option<Predicted> {
        self.tree.predicted.lock()[form.slot()]
    }

    /// The worth of keeping `form` fast across the whole subtree at `now`, each shared block counted once.
    pub fn subtree_worth(&self, form: FormKind, now: u64) -> Worth {
        let mut total = 0.0;
        self.walk(&mut HashSet::new(), &mut |block| total += block.worth(form, now).0);
        Worth(total)
    }

    /// What the whole subtree has cost, each shared block counted once: where the expensive making is.
    pub fn subtree_cost(&self) -> Cost {
        let mut total = Cost::default();
        self.walk(&mut HashSet::new(), &mut |block| {
            let cost = block.cost();
            total.makes += cost.makes;
            total.making += cost.making;
            total.bytes += cost.bytes;
        });
        total
    }

    pub(crate) fn walk(&self, seen: &mut HashSet<ElementId>, visit: &mut dyn FnMut(&MemoryBlock)) {
        if !seen.insert(self.id()) {
            return;
        }
        visit(self);
        for child in self.children() {
            child.walk(seen, visit);
        }
    }
}
