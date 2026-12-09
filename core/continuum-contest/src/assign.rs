//! Seeded, balanced assignment (SELECTION.md, "The classes"; Codex, 2026-11-28: never a fixed alternation, which can lock
//! to alternating cheap and expensive work, never by the situation alone, which gives a recurring situation always to one
//! arm). Within each block of as many trials as there are contestants, every contestant takes one, in an order drawn
//! from the seed: balanced over every block, unpredictable within it, reproducible from the seed. Each trial gets its
//! own id.

use std::num::NonZeroUsize;

use super::trial::{ContestantId, TrialId};

/// SplitMix64: a small, fast, well-mixed generator, enough for drawing an assignment order (not for anything secret).
#[derive(Debug, Clone, Copy)]
pub struct Seed(u64);

impl Seed {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A draw in `0..bound`.
    pub fn below(&mut self, bound: NonZeroUsize) -> usize {
        (self.draw() % bound.get() as u64) as usize
    }
}

/// Assigns each trial to one of its contestants.
pub struct Assigner {
    contestants: Vec<ContestantId>,
    seed: Seed,
    block: Vec<usize>,
    next: TrialId,
}

impl Assigner {
    /// Trials are issued on `first.island`, from `first.seq`, so a recovered contest continues its ids where it left off.
    pub fn new(contestants: &[ContestantId], seed: Seed, first: TrialId) -> Self {
        Self {
            contestants: contestants.to_vec(),
            seed,
            block: Vec::new(),
            next: first,
        } // cold: an assigner is built once, with its contest
    }

    /// The next trial's id and its contestant; `None` with no contestants.
    pub fn assign(&mut self) -> Option<(TrialId, ContestantId)> {
        if self.contestants.is_empty() {
            return None;
        }
        if self.block.is_empty() {
            // a fresh block: every contestant once, shuffled (Fisher-Yates), drawn from the back
            self.block.extend(0..self.contestants.len());
            for at in (1..self.block.len()).rev() {
                let other = self.seed.below(NonZeroUsize::MIN.saturating_add(at));
                self.block.swap(at, other);
            }
        }
        let at = self.block.pop()?;
        let id = self.next;
        self.next.seq += 1;
        Some((id, self.contestants[at]))
    }
}
