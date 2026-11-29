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
use crate::genome::composer::Composed;

/// The shared slot: the cycle proposes into it and pages genes in for exams; the faculty reads what
/// a request carries and adopts the proposal at her view's start.
pub type GenomeHandle = Arc<GenomeSlot>;

/// A fresh slot: the base model, nothing proposed.
pub fn empty_genome() -> GenomeHandle {
    Arc::new(GenomeSlot::default())
}

#[derive(Default)]
pub struct GenomeSlot {
    /// What her next generation request carries: read wait-free on every generation.
    applied: ArcSwap<Vec<ActiveAdapterRequest>>,
    /// The composer's set, waiting for her view's start.
    pending: Mutex<Option<Vec<ActiveAdapterRequest>>>,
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
        self.applied.load_full()
    }

    /// The composer's choice for this turn (see the module docs).
    pub fn propose(&self, composed: Composed) -> Proposed {
        let Composed { proposed, held } = composed;
        let mut pending = self.pending.lock();
        match held {
            Some(held) if !same_basis(&held.genes, &proposed.genes) => {
                self.applied.store(Arc::new(held.genes));
                *pending = Some(proposed.genes);
                Proposed::Deferred
            }
            _ => {
                self.applied.store(Arc::new(proposed.genes));
                *pending = None;
                Proposed::Applied
            }
        }
    }

    /// Her view started: the pending set, if any, is what this act's request carries. Returns the
    /// set adopted.
    pub fn adopt_at_start(&self) -> Option<Arc<Vec<ActiveAdapterRequest>>> {
        let genes = Arc::new(self.pending.lock().take()?);
        self.applied.store(Arc::clone(&genes));
        Some(genes)
    }

    /// Page `genes` in now, whatever her blocks hold: a gene exam or an eval measures exactly the
    /// genome it set, so nothing is deferred and nothing pending survives it.
    pub fn page_in(&self, genes: Arc<Vec<ActiveAdapterRequest>>) {
        let mut pending = self.pending.lock();
        self.applied.store(genes);
        *pending = None;
    }

    /// The same slot state as `other`: her mind cycle thinks with her live cycle's genes.
    pub fn mirror(&self, other: &GenomeSlot) {
        let theirs = other.pending.lock().clone();
        let mut pending = self.pending.lock();
        self.applied.store(other.applied.load_full());
        *pending = theirs;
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
