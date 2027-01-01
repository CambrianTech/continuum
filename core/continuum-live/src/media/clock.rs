//! This node's one media clock: the core process's monotonic time, on which what is seen and heard here is compared.
//!
//! A producer in another process or on another machine keeps its own clock and says how it lies on this one when it opens
//! (`continuum_frame::ClockMap`); nothing guesses it from when things arrive.

use std::sync::OnceLock;
use std::time::Instant;

use continuum_frame::{ArrivalTime, CaptureTime, ClockMap};

/// `at` on this node's media clock.
pub fn node_time(at: Instant) -> ArrivalTime {
    static START: OnceLock<Instant> = OnceLock::new();
    let since = at.saturating_duration_since(*START.get_or_init(Instant::now));
    ArrivalTime(since.as_micros() as u64) // 2^64 us is 584,000 years of uptime
}

/// The clock of a producer that stamps with this one: `at` is the same moment on both.
pub fn own_clock(at: Instant) -> ClockMap {
    let arrived = node_time(at);
    ClockMap { captured: CaptureTime(arrived.0), arrived, uncertain: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // what this catches: each voice counting time from when it opened, so two that spoke at once look apart by however
    // long lay between their openings.
    #[test]
    fn two_producers_of_this_process_are_on_one_clock() {
        node_time(Instant::now()); // the clock has begun: a stall before `first` cannot put it ahead of it
        let first = Instant::now();
        let (first, second) = (first + Duration::from_millis(40), first + Duration::from_millis(290));
        let (one, other) = (own_clock(first), own_clock(second));
        assert_eq!(other.captured.0 - one.captured.0, 250_000);
        assert_eq!((one.arrived.0, one.uncertain), (one.captured.0, 0));
    }
}
