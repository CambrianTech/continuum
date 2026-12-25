//! A source advances only on arrival. Use the local monotonic clock for work
//! budgets, leaving the sender's timestamp untouched for cross-stream alignment.
use std::time::{Duration, Instant};

pub(super) struct Cadence {
    period: Duration,
    next: Option<Instant>,
}

impl Cadence {
    pub(super) fn new(period: Duration) -> Self {
        Self { period, next: None }
    }

    pub(super) fn due(&mut self, now: Instant) -> bool {
        let next = self.next.unwrap_or(now);
        let Some(late) = now.checked_duration_since(next) else {
            return false;
        };
        // Keep phase across ordinary frame jitter. After a gap restart on
        // this frame so a backlog cannot trigger a burst of catch-up work.
        self.next = Some(if late > self.period / 2 { now } else { next } + self.period);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_rates_keep_phase_and_share_the_same_source_frames() {
        let start = Instant::now();
        let mut fast = Cadence::new(Duration::from_millis(200));
        let mut full = Cadence::new(Duration::from_secs(1));
        let mut counts = (0, 0);
        // 29.97 fps. Resetting deadlines to arrival + period drifts.
        for i in 0..1799 {
            let at = start + Duration::from_micros(i * 1_001_000 / 30);
            let small = fast.due(at);
            counts.0 += usize::from(small);
            if full.due(at) {
                assert!(small);
                counts.1 += 1;
            }
        }
        assert_eq!(counts, (300, 60));
    }

    #[test]
    fn long_gap_and_queued_arrivals_only_take_one_frame() {
        let start = Instant::now();
        let mut sampler = Cadence::new(Duration::from_millis(200));
        let mut take = |ms| sampler.due(start + Duration::from_millis(ms));
        assert!(take(0));
        assert!(take(4999));
        assert!(!take(4999));
        assert!(!take(5000));
        assert!(!take(5198));
        assert!(take(5199));
    }
}
