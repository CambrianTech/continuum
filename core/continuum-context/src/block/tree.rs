//! Blocks of blocks (UNIFIED-PAGING.md, "Blocks of blocks: a tree"; Joel, 2026-12-02: "Usually it's trees so like
//! blocks of blocks of blocks. That's how information works everywhere"). A block's children are blocks, in order: a
//! file's spans under its file, files under their directory, under her activity, under her. A child is shared by `Arc`,
//! so one file read by several minds is one block under each of their parents (a DAG), and it lives while any parent
//! holds it. Each parent keeps how often each child is read in the frames the parent is active: that is the
//! prediction context ("it gives the prediction context"), learned on the shared block for every mind that reaches it.
//! An expectation told to a parent goes down to its children weighted by those rates; a new child starts at its
//! siblings' mean, so a block with no history is predicted by where it lives.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Weak};

use parking_lot::RwLock;

use super::history::Cost;
use super::reads::FormKind;
use continuum_blocks::life::Form;
use super::worth::Worth;
use super::MemoryBlock;
use crate::cause::ElementId;

/// No frame yet: frames are stored plus one, so zero means never.
const NEVER: u64 = 0;

/// Mark `frame` as seen in `last` (stored plus one): whether this is the first time in that frame.
fn first_in(last: &AtomicU64, frame: u64) -> bool {
    last.fetch_max(frame + 1, Ordering::AcqRel) < frame + 1
}

/// A child's record of one parent it is under: how often it was read in the frames that parent was touched. Kept by
/// the child, so a read updates its own atomics and never locks or scans the parent.
struct Under {
    parent: Weak<MemoryBlock>,
    /// The parent's touched frames when it was adopted: its rate counts only what came after.
    adopted_at: u64,
    frames: AtomicU64,
    last: AtomicU64,
}

/// A prediction a parent passed down: the frame, and how likely the read is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Predicted {
    pub frame: u64,
    pub likely: f64,
}

/// One form's prediction as two atomics: the frame (plus one; zero is none) and the likelihood's bits. A read spends
/// it with one load in the common case where there is none.
#[derive(Default)]
struct Prediction {
    frame: AtomicU64,
    likely: AtomicU64,
}

/// The tree's per-block state: the parents it is under (weak: a parent holds its children, never the reverse), its
/// children in order, how many distinct frames anything at or under it was read in, and its parents' predictions.
#[derive(Default)]
pub(crate) struct Tree {
    under: RwLock<Vec<Arc<Under>>>,
    children: RwLock<Vec<Arc<MemoryBlock>>>,
    touched: AtomicU64,
    last_touched: AtomicU64,
    predicted: [Prediction; FormKind::ALL.len()],
}

impl MemoryBlock {
    /// Hold `child` last among its children: it lives while this block holds it, and its reads now teach this block.
    pub fn adopt(&self, child: Arc<MemoryBlock>) {
        let adopted_at = self.tree.touched.load(Ordering::Acquire);
        child.tree.under.write().push(Arc::new(Under { parent: Weak::clone(&self.me), adopted_at, frames: AtomicU64::new(0), last: AtomicU64::new(NEVER) }));
        self.tree.children.write().push(child);
    }

    /// Let go of the child `id`: it dies unless another parent or holder keeps it.
    pub fn let_go(&self, id: ElementId) -> Option<Arc<MemoryBlock>> {
        let child = {
            let mut children = self.tree.children.write();
            let at = children.iter().position(|child| child.id() == id)?;
            children.remove(at)
        };
        child.tree.under.write().retain(|under| !Weak::ptr_eq(&under.parent, &self.me));
        Some(child)
    }

    /// Its children in order.
    pub fn children(&self) -> Vec<Arc<MemoryBlock>> {
        self.tree.children.read().clone()
    }

    /// Something at or under it was read in `frame`. Only the first time in a frame does anything: each parent's
    /// record in this block counts the frame, and the parent is touched in turn, so a frame climbs the tree once.
    pub(crate) fn touched(&self, frame: u64) {
        if !first_in(&self.tree.last_touched, frame) {
            return;
        }
        self.tree.touched.fetch_add(1, Ordering::AcqRel);
        let parents: Vec<Arc<MemoryBlock>> = self
            .tree
            .under
            .read()
            .iter()
            .filter_map(|under| {
                if first_in(&under.last, frame) {
                    under.frames.fetch_add(1, Ordering::AcqRel);
                }
                under.parent.upgrade()
            })
            .collect();
        for parent in parents {
            parent.touched(frame);
        }
    }

    /// The last frame anything at or under it was read in.
    pub(crate) fn last_touched(&self) -> Option<u64> {
        self.tree.last_touched.load(Ordering::Acquire).checked_sub(1)
    }

    /// The likelihood each child is read when this block is: its own rate, pulled toward its siblings' mean by one
    /// frame of evidence, so a child with no frames yet gets the mean.
    fn likelihoods(&self) -> Vec<(Arc<MemoryBlock>, f64)> {
        let touched = self.tree.touched.load(Ordering::Acquire);
        let children = self.tree.children.read();
        let counts: Vec<(u64, u64)> = children
            .iter()
            .map(|child| {
                let under = child.tree.under.read();
                match under.iter().find(|under| Weak::ptr_eq(&under.parent, &self.me)) {
                    Some(under) => (under.frames.load(Ordering::Acquire), touched.saturating_sub(under.adopted_at)),
                    None => (0, 0), // let go meanwhile: it predicts nothing here
                }
            })
            .collect();
        let known: Vec<f64> = counts.iter().filter(|(_, seen)| *seen > 0).map(|(frames, seen)| *frames as f64 / *seen as f64).collect();
        let mean = match known.len() {
            0 => 0.0, // nothing under this block was ever read: it predicts nothing
            n => known.iter().sum::<f64>() / n as f64,
        };
        children.iter().zip(counts).map(|(child, (frames, seen))| (Arc::clone(child), (frames as f64 + mean) / (seen as f64 + 1.0))).collect()
    }

    /// Pass an expectation of `form` in `frame`, `likely` to happen here, down to the children by how they are read
    /// with this block. A shared child keeps the strongest prediction it is given.
    pub(crate) fn predict_children(&self, form: FormKind, frame: u64, likely: f64) {
        for (child, rate) in self.likelihoods() {
            let passed = likely * rate;
            if passed > 0.0 && child.predicted(form, Predicted { frame, likely: passed }) {
                child.predict_children(form, frame, passed);
            }
        }
    }

    /// Take a prediction if it is stronger, or as strong and sooner, than the one held; whether it was taken.
    fn predicted(&self, form: FormKind, offer: Predicted) -> bool {
        let better = self.prediction(form).is_none_or(|now| offer.likely > now.likely || (offer.likely == now.likely && offer.frame < now.frame));
        if better {
            let held = &self.tree.predicted[form.slot()];
            held.likely.store(offer.likely.to_bits(), Ordering::Release);
            held.frame.store(offer.frame + 1, Ordering::Release);
        }
        better
    }

    /// A read of `form` in `frame` meets any prediction due by then: one load when there is none.
    pub(crate) fn spend_prediction(&self, form: FormKind, frame: u64) {
        let held = &self.tree.predicted[form.slot()];
        let due = held.frame.load(Ordering::Acquire);
        if due != NEVER && due - 1 <= frame {
            let _spent_or_replaced = held.frame.compare_exchange(due, NEVER, Ordering::AcqRel, Ordering::Acquire);
        }
    }

    /// What its parents predicted for `form`.
    pub fn prediction(&self, form: FormKind) -> Option<Predicted> {
        let held = &self.tree.predicted[form.slot()];
        let frame = held.frame.load(Ordering::Acquire).checked_sub(1)?;
        Some(Predicted { frame, likely: f64::from_bits(held.likely.load(Ordering::Acquire)) })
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
        for child in self.tree.children.read().iter() {
            child.walk(seen, visit);
        }
    }
}
