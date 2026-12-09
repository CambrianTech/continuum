//! A fact with the moment its producer said it, so a consumer attributes it to when it happened, never to when a backlog
//! let it be heard (Codex's review of the run's account, 2026-11-30: a dequeue stamp moved events across 900 s windows).
//! Here, below every producer, so the engine's turns and the kernel's memory polls carry the one envelope.

use super::EpochMs;

/// `fact`, said at `said_ms` (milliseconds since the epoch, on the wall clock).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamped<T> {
    pub said_ms: u64,
    pub fact: T,
}

impl<T> Stamped<T> {
    /// `fact`, said now.
    pub fn now(fact: T) -> Self {
        Self {
            said_ms: EpochMs::now().millis(),
            fact,
        }
    }
}
