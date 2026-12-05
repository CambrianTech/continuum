//! What keeping one of its forms on a fast tier is worth, said by the block from its own history (Joel, 2026-12-02:
//! "you can find how to prioritize organically because it's a matter of finding where the costs are occurring which
//! is in their histories... I kind of lean more towards keeping it in the block encapsulated"). The cache asks each
//! block and orders by the answer; it never computes a block's priority from outside.
//!
//! Worth is the time it saves per byte it holds: what making the form again would cost (its measured making time),
//! discounted by how many frames until it is read (an expectation it was told, else its own read cadence), over the
//! bytes it occupies. A form never read and never expected is worth nothing to keep fast.

use std::time::Duration;

/// Seconds saved per byte held, for one form of one block: higher keeps it on a faster tier.
#[derive(Clone, Copy, Debug, PartialEq, PartialOrd)]
pub struct Worth(pub f64);

/// When a form will next be read, as the block knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NextRead {
    /// Something told it the frame.
    Expected(u64),
    /// Its own cadence: read `reads` times between its birth and its last read.
    Cadence { born: u64, last: u64, reads: u64 },
    /// Never read and nothing expects it.
    Unknown,
}

impl NextRead {
    /// Frames from `now` until the read.
    fn frames_from(self, now: u64) -> Option<u64> {
        match self {
            NextRead::Expected(at) => Some(at.saturating_sub(now)),
            // a cadence is only known once read: `reads` is at least one where `last` exists
            NextRead::Cadence { reads: 0, .. } => None,
            NextRead::Cadence { born, last, reads } => {
                let interval = last.saturating_sub(born) / reads;
                Some((last + interval).saturating_sub(now))
            }
            NextRead::Unknown => None,
        }
    }
}

/// The worth of keeping a form that costs `remake` to make again and holds `bytes`, next read as `next`, at `now`.
pub(crate) fn of(remake: Duration, bytes: usize, next: NextRead, now: u64) -> Worth {
    match (next.frames_from(now), bytes) {
        (None, _) | (_, 0) => Worth(0.0),
        (Some(frames), bytes) => Worth(remake.as_secs_f64() / (bytes as f64 * (1 + frames) as f64)),
    }
}
