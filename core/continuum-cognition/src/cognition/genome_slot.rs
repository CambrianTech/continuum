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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use arc_swap::ArcSwap;
use continuum_base::mind_room::Stream;
use parking_lot::Mutex;

use crate::ai::types::ActiveAdapterRequest;
use crate::genome::composer::{Composed, Matched, Unread};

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
    /// What her next generation request carries: read wait-free on every generation.
    applied: ArcSwap<Vec<ActiveAdapterRequest>>,
    /// The composer's sets, waiting for her views' starts; its guard orders every write.
    pending: Mutex<Waiting>,
    /// What her turn site asked of her genes, waiting for the tick that resolves her turn's activity.
    asked: Mutex<Option<Asked>>,
}

/// What waits, each set with the stream it was composed for: a view of one activity never adopts what was chosen for another
/// (Codex on #6633).
#[derive(Debug, Clone, Default)]
struct Waiting {
    /// The stream her turn continues, as its composition said; `None` when her genes could not be read for it, and then
    /// nothing is adopted: what waits may have been retired since.
    turn: Option<Stream>,
    sets: HashMap<Stream, Vec<ActiveAdapterRequest>>,
    /// The streams whose genes were chosen, none among them included: a view of one asks nothing again, and a stream
    /// that is not here was never chosen for.
    chosen: HashSet<Stream>,
    /// Why this turn's genes are not known, when they could not be read: what the slot carries is another turn's.
    unread: Option<Unread>,
}

/// What a turn asks of her genes. Each activity of hers continues its own stream (`mind_room::Stream::of`) whose
/// blocks were computed under their own genes, and which one her turn continues is known only once her tick
/// resolves the activity, so the ask waits in the slot for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// Chosen by the line her mind is on.
    By(String),
    /// Nothing said to choose by: they stay as the blocks her turn continues hold them; for a stream never chosen for,
    /// its activity is what they are chosen by.
    Kept,
}

type PendingGuard<'a> = parking_lot::MutexGuard<'a, Waiting>;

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

    /// The composer's answer to a turn with no line to choose by: what this activity's blocks hold, whichever activity
    /// her last request was for. It is [`Self::propose`]d, but a set a line chose for this activity before keeps waiting
    /// for its view's start, while every gene of it may still run.
    pub fn keep(&self, composed: Composed) -> Proposed {
        let mut guard = self.pending.lock();
        let (blocks, waits) = (composed.blocks, guard.sets.remove(&composed.blocks));
        let waits = waits.filter(|set| set.iter().all(|gene| composed.runnable.contains(&gene.path)));
        let proposed = self.settle(&mut guard, composed);
        if let Some(waits) = waits {
            guard.sets.insert(blocks, waits);
        }
        proposed
    }

    /// The composer's choice for this turn (see the module docs).
    pub fn propose(&self, composed: Composed) -> Proposed {
        let mut guard = self.pending.lock();
        if composed.matched == Matched::Weighed {
            guard.chosen.insert(composed.blocks);
        }
        self.settle(&mut guard, composed)
    }

    /// Whether genes were ever chosen for `blocks`. A turn nobody spoke in chooses by its activity only while they were
    /// not: a second view of a scene swaps nothing, and is not weighed again when none fitted.
    pub fn chosen(&self, blocks: Stream) -> bool {
        self.pending.lock().chosen.contains(&blocks)
    }

    /// Her genes could not be read for this turn, for `why`: it is not sent ([`Self::why_unread`]), and adopts nothing.
    pub fn unread(&self, why: Unread) {
        let mut guard = self.pending.lock();
        guard.turn = None;
        guard.unread = Some(why);
    }

    /// Why this turn may not be sent: what the slot carries was chosen for another, or, after a restart, by nobody.
    /// `None` when her genes were read, though she may have none.
    pub fn why_unread(&self) -> Option<Unread> {
        self.pending.lock().unread.clone()
    }

    fn settle(&self, guard: &mut PendingGuard<'_>, composed: Composed) -> Proposed {
        let Composed { blocks, proposed, held, .. } = composed;
        guard.turn = Some(blocks);
        guard.unread = None;
        match held {
            // A cached base-only stream must not postpone its first runnable genes.
            // The engine reconciles the changed basis before it reuses any rows.
            Some(held) if !held.genes.is_empty() && !same_basis(&held.genes, &proposed.genes) => {
                guard.sets.insert(blocks, proposed.genes);
                self.publish(guard, Arc::new(held.genes));
                Proposed::Deferred
            }
            _ => {
                guard.sets.remove(&blocks);
                self.publish(guard, Arc::new(proposed.genes));
                Proposed::Applied
            }
        }
    }

    /// Her view started: the set that waits for the activity her turn is in, if any, is what this act's request carries.
    /// Returns the set adopted.
    pub fn adopt_at_start(&self) -> Option<Arc<Vec<ActiveAdapterRequest>>> {
        let mut guard = self.pending.lock();
        let turn = guard.turn?;
        let genes = Arc::new(guard.sets.remove(&turn)?);
        self.publish(&mut guard, Arc::clone(&genes));
        Some(genes)
    }

    /// Page `genes` in now, whatever her blocks hold: a gene exam or an eval measures exactly the
    /// genome it set, so nothing is deferred and nothing pending survives it.
    pub fn page_in(&self, genes: Arc<Vec<ActiveAdapterRequest>>) {
        let mut guard = self.pending.lock();
        *guard = Waiting::default();
        self.publish(&mut guard, genes);
    }

    /// The same slot state as `other`: her mind cycle thinks with her live cycle's genes. Both of
    /// `other`'s fields are read under its guard, released before this slot's is taken, so the copy is
    /// one revision of it and two slots mirroring each other cannot deadlock.
    pub fn mirror(&self, other: &GenomeSlot) {
        let (applied, waiting) = {
            let theirs = other.pending.lock();
            (other.applied.load_full(), theirs.clone())
        };
        let mut guard = self.pending.lock();
        *guard = waiting;
        self.publish(&mut guard, applied);
    }

    /// The one write of what her request carries, under the guard that orders writes.
    fn publish(&self, _: &mut PendingGuard<'_>, applied: Arc<Vec<ActiveAdapterRequest>>) {
        self.applied.store(applied);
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
