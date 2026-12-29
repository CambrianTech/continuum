//! The duty-cycle bound, moved out of the kernel's runtime::daemon with the disk relief
//! that paces itself by it (card 8c8508cf): pure arithmetic, and used on both sides of
//! the cut, so per §9.0 it belongs below both.

use std::time::Duration;

/// A RECURRING MEASUREMENT'S CADENCE IS BOUNDED BY ITS OWN COST. A periodic walk, scan or
/// fan-out that costs T is repeated no sooner than `RESTS_PER_COST` × T later — at most
/// 1/20 of one core on average — and never sooner than the daemon's own floor. The
/// measurement stays exact; only its cadence follows its price. Written for the disk
/// scanner (#4239: a 2.4 M-entry tree walked in 90 s every 300 s) and the verdict sweep
/// (a `git status` fan-out over 335 checkouts every 180 s, running continuously); one
/// rule, one place.
pub const RESTS_PER_COST: u32 = 20;

/// PURE: how long after work that took `last` the same work runs again — the duty-cycle
/// bound above, floored at `floor` (the daemon's tick).
pub fn paced_delay(floor: Duration, last: Duration) -> Duration {
    floor.max(last.saturating_mul(RESTS_PER_COST))
}