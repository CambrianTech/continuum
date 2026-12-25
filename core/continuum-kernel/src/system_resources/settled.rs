//! One full pass per measurement.
//!
//! A pool that ran its whole ladder and could not give what was asked has done all it can with this
//! observation of its directory. Asked again before the scanner observes the directory again, it
//! repeats the same reads to the same answer: on the IntelMac (2026-11-04) every 5 s broker tick ran
//! two process-table reads for nothing (card b958bed4, the cargo pool); on the M5 (2026-12-23) relief
//! asked the worktree pool 91 times in 54 minutes, 3.3 s of git reads each, for 0 bytes (card
//! f8a71b84). So a pool settles at the observation it exhausted, and stands down until the next.
//!
//! What may have changed without the directory's size moving (a guard released, a worktree gone
//! idle, a branch pushed) is read again at the next observation: the scanner counts every walk, not
//! only the ones that found a different size. A cause that ends on its own inside an observation (a
//! build lock, a running image) is the pool's to leave unsettled, or to watch and reopen on.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The observation of its directory at which a pool last exhausted itself, if any.
#[derive(Debug)]
pub(crate) struct Settled(AtomicU64);

impl Settled {
    /// No observation counts this high: the scanner counts up from zero.
    const OPEN: u64 = u64::MAX;

    pub(crate) fn open() -> Self {
        Self(AtomicU64::new(Self::OPEN))
    }

    /// Whether the pool already did all it could with `observation`.
    pub(crate) fn at(&self, observation: u64) -> bool {
        self.0.load(Relaxed) == observation
    }

    pub(crate) fn settle(&self, observation: u64) {
        self.0.store(observation, Relaxed);
    }
}
