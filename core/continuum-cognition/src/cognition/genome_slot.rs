//! Her genome as the engine runs it: the genes her next generation request carries, and the set the
//! composer proposes, held until her view starts again (card c4905d7f).
//!
//! The engine clears a mind's KV whenever her gene set or a scale changes (her blocks are computed
//! under one gene signature), so a change mid-epoch re-prefills her whole context: Benchy, the M5,
//! 2026-11-29, 131,083 tokens at 18:04 and 279,770 over two turns 17:18-17:51, each a set change
//! between two appends. Her view's start re-renders her view anyway, so a change rides it: the
//! composer proposes every turn, this slot sends what her blocks hold until her view starts, and
//! the start adopts the proposal in the same prefill. A mind holding no blocks has nothing to keep,
//! so her proposal applies at once.

use std::sync::Arc;

use arc_swap::ArcSwap;
use parking_lot::Mutex;

use crate::ai::types::ActiveAdapterRequest;
use crate::genome::carried::Why;
use crate::genome::composer::{Composed, Perception, Phenotype};

/// The shared slot: the cycle proposes into it and pages genes in for exams; the faculty reads what
/// a request carries and adopts the proposal at her view's start.
pub type GenomeHandle = Arc<GenomeSlot>;

/// A fresh slot: the base model, nothing proposed.
pub fn empty_genome() -> GenomeHandle {
    Arc::new(GenomeSlot::default())
}

/// Every write to the slot happens under `pending`'s guard, which [`GenomeSlot::publish`] requires,
/// so a proposal, an adoption, a page-in and a mirror are each one step against the others (Codex on
/// #6326: an adoption that took the pending set, released the lock and then stored it overwrote an
/// exam's page-in made in between). A request reads `applied` wait-free, never under the lock.
#[derive(Default)]
pub struct GenomeSlot {
    /// What her next generation request carries, and why: read wait-free on every generation.
    applied: ArcSwap<Worn>,
    /// The composer's set and what it was chosen by, waiting for her view's start; its guard orders every write.
    pending: Mutex<Option<Waiting>>,
    /// What her turn site asked of her genes, waiting for the tick that resolves her turn's activity.
    asked: Mutex<Option<Asked>>,
}

/// What a turn asks of her genes. Each activity of hers continues its own stream (`mind_room::Stream::of`) whose
/// blocks were computed under their own genes, and which one her turn continues is known only once her tick
/// resolves the activity, so the ask waits in the slot for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// Chosen by the line her mind is on.
    By(String),
    /// Nothing said to choose by: they stay as the blocks her turn continues hold them.
    Kept,
}

/// A composed set that waits for her view's start, with the perception it was chosen by.
type Waiting = (Vec<ActiveAdapterRequest>, Perception);

type PendingGuard<'a> = parking_lot::MutexGuard<'a, Option<Waiting>>;

/// The genes her next request carries and why it carries them (`genome::carried`): the engine applies them
/// whatever the reason, and only a set she chose by measuring may be kept as her choice (`genome::last_applied`).
#[derive(Debug, Clone, PartialEq)]
pub struct Worn {
    pub genes: Arc<Vec<ActiveAdapterRequest>>,
    pub why: Why,
}

impl Default for Worn {
    /// A fresh slot: the base model, nothing chosen.
    fn default() -> Self {
        Self { genes: Arc::default(), why: Why::Held }
    }
}

/// What a proposal did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Proposed {
    /// It is what her blocks hold, or she holds none: her next request carries it.
    Applied,
    /// It differs from what her blocks hold: her next request carries the held set, and her view's
    /// next start adopts this one.
    Deferred,
}

impl GenomeSlot {
    /// What her next generation request carries.
    pub fn applied(&self) -> Arc<Vec<ActiveAdapterRequest>> {
        Arc::clone(&self.applied.load().genes)
    }

    /// What her next generation request carries, with its reason.
    pub fn worn(&self) -> Arc<Worn> {
        self.applied.load_full()
    }

    /// Her next turn's genes are `asked`, at the tick that knows her turn's stream.
    pub fn ask(&self, asked: Asked) {
        *self.asked.lock() = Some(asked);
    }

    /// What her turn site asked, taken once.
    pub fn asked(&self) -> Option<Asked> {
        self.asked.lock().take()
    }

    /// A turn with no line to choose by continues blocks that hold `held`: its request carries them, whichever
    /// activity her last request was for, and a proposal that waits keeps waiting for her view's start. Holding no
    /// blocks there (`None`) she has nothing to keep, and her request carries what it carried.
    pub fn keep(&self, held: Option<Phenotype>) {
        let Some(held) = held else { return };
        let mut guard = self.pending.lock();
        let waits = guard.take();
        self.publish(&mut guard, Arc::new(Worn { genes: Arc::new(held.genes), why: Why::Held }), waits);
    }

    /// The composer's choice for this turn (see the module docs).
    pub fn propose(&self, composed: Composed) -> Proposed {
        let Composed { proposed, held, perception } = composed;
        let mut guard = self.pending.lock();
        match held {
            Some(held) if !same_basis(&held.genes, &proposed.genes) => {
                self.publish(&mut guard, Arc::new(Worn { genes: Arc::new(held.genes), why: Why::Held }), Some((proposed.genes, perception)));
                Proposed::Deferred
            }
            _ => {
                self.publish(&mut guard, Arc::new(Worn { genes: Arc::new(proposed.genes), why: Why::Composed(perception) }), None);
                Proposed::Applied
            }
        }
    }

    /// Her view started: the pending set, if any, is what this act's request carries. Returns the
    /// set adopted.
    pub fn adopt_at_start(&self) -> Option<Arc<Vec<ActiveAdapterRequest>>> {
        let mut guard = self.pending.lock();
        let (genes, perception) = guard.take()?;
        let genes = Arc::new(genes);
        let adopted = Worn { genes: Arc::clone(&genes), why: Why::Composed(perception) };
        self.publish(&mut guard, Arc::new(adopted), None);
        Some(genes)
    }

    /// Page `genes` in now, whatever her blocks hold: a gene exam or an eval measures exactly the
    /// genome it set, so nothing is deferred and nothing pending survives it.
    pub fn page_in(&self, genes: Arc<Vec<ActiveAdapterRequest>>) {
        let mut guard = self.pending.lock();
        self.publish(&mut guard, Arc::new(Worn { genes, why: Why::Exam }), None);
    }

    /// The same slot state as `other`: her mind cycle thinks with her live cycle's genes. Both of
    /// `other`'s fields are read under its guard, released before this slot's is taken, so the copy is
    /// one revision of it and two slots mirroring each other cannot deadlock.
    pub fn mirror(&self, other: &GenomeSlot) {
        let (applied, pending) = {
            let theirs = other.pending.lock();
            (other.applied.load_full(), theirs.clone())
        };
        let mut guard = self.pending.lock();
        self.publish(&mut guard, applied, pending);
    }

    /// The one write: what her request carries and what waits, under the guard that orders writes.
    fn publish(&self, guard: &mut PendingGuard<'_>, applied: Arc<Worn>, pending: Option<Waiting>) {
        self.applied.store(applied);
        **guard = pending;
    }
}

/// Whether two gene sets compute the same blocks: the engine compares each gene's path and its exact
/// scale (fork `are_lora_equal`), in any order, at the f32 it applies (`AppliedGene::scale`).
fn same_basis(a: &[ActiveAdapterRequest], b: &[ActiveAdapterRequest]) -> bool {
    basis_key(a) == basis_key(b)
}

fn basis_key(genes: &[ActiveAdapterRequest]) -> Vec<(&str, u32)> {
    let mut pairs: Vec<(&str, u32)> = genes.iter().map(|gene| (gene.path.as_str(), (gene.scale as f32).to_bits())).collect();
    pairs.sort_unstable();
    pairs
}

#[cfg(test)]
#[path = "genome_slot/tests.rs"]
mod tests;
