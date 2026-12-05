//! The most tokens one prefill step may move on this engine: as many as its measured time a row fits in the act bound
//! (`Urgency::act_bound`, the longest any turn of the Core may take). A step is one decode call, one Metal command
//! buffer: on a slow GPU a whole batch is one buffer running for many seconds, past the window server's watchdog on
//! a GPU that drives a display, and past every waiting mind's bound on any device.
//!
//! The batch was the step before a mind was measured (`lane::step_tokens` gives the whole batch to an unmeasured
//! mind): 2048 tokens, measured on the M5 (`lane_args::UBATCH_TOKENS`). IntelMac's Radeon 560X (2026-12-05 05:09Z)
//! passed its small warm-up, then the first real act's command buffer failed and the device stayed failed.
//!
//! The engine's first prefill step moves one token, which measures it. A row's time measured on a step includes the
//! step's fixed cost, so it is never less than the true time a row: the next step's size never overshoots the bound at
//! that depth, and grows as bigger steps spread the fixed cost (a few steps to the whole batch on the M5). Each step's
//! own time sets the next, so a deeper prompt's dearer rows shrink it, both ways.

use std::num::NonZeroUsize;
use std::time::Duration;

use continuum_sage::component::Urgency;

pub(super) struct StepCeiling {
    /// The engine's batch: no step moves more.
    batch: NonZeroUsize,
    /// The last prefill step's time a row, in nanoseconds: `None` before this engine's first.
    per_row: Option<u128>,
}

impl StepCeiling {
    pub(super) fn new(batch: NonZeroUsize) -> Self {
        Self { batch, per_row: None }
    }

    /// The most tokens the next prefill step may move.
    pub(super) fn tokens(&self) -> NonZeroUsize {
        let Some(per_row) = self.per_row else { return NonZeroUsize::MIN };
        match usize::try_from(Urgency::act_bound().as_nanos() / per_row.max(1)) {
            Ok(fits) => match NonZeroUsize::new(fits) {
                Some(fits) => fits.min(self.batch),
                None => NonZeroUsize::MIN, // a row dearer than the bound: the least step there is
            },
            Err(_) => self.batch, // more rows fit than a usize counts
        }
    }

    /// A prefill step moved `rows` in `took`. It teaches when it moved all the ceiling allowed, when nothing is known
    /// yet, or when it overran the bound. A step cut shorter (at a view boundary, or by the lane) is mostly its fixed
    /// cost: its time a row would shrink the next step for no reason.
    pub(super) fn stepped(&mut self, rows: NonZeroUsize, took: Duration) {
        if self.per_row.is_none() || rows >= self.tokens() || took > Urgency::act_bound() {
            self.per_row = Some(took.as_nanos() / rows.get() as u128); // lossless: a usize widens into a u128
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(n: usize) -> NonZeroUsize {
        match NonZeroUsize::new(n) {
            Some(n) => n,
            None => panic!("{n} rows"),
        }
    }

    // what this catches: IntelMac's Radeon, 2026-12-05: an unmeasured engine's first prefill step was the whole
    // 2048-token batch, one command buffer the watchdog killed. The first step measures with one token; each step
    // after fits the act bound at its measured time a row, never more than the batch, and follows a dearer depth down.
    #[test]
    fn a_step_fits_the_act_bound_at_the_engines_measured_time_a_row() {
        let mut ceiling = StepCeiling::new(rows(2048));
        assert_eq!(ceiling.tokens(), rows(1), "unmeasured: one token measures the engine");
        ceiling.stepped(rows(1), Duration::from_millis(120)); // a slow GPU's first token, fixed cost and all
        assert_eq!(ceiling.tokens(), rows(8), "1 s at 120 ms a row");
        ceiling.stepped(rows(8), Duration::from_millis(200));
        assert_eq!(ceiling.tokens(), rows(40), "1 s at 25 ms a row: the fixed cost spread, the step grows");
        ceiling.stepped(rows(40), Duration::from_millis(100));
        assert_eq!(ceiling.tokens(), rows(400));
        ceiling.stepped(rows(400), Duration::from_millis(100)); // a fast device
        assert_eq!(ceiling.tokens(), rows(2048), "never more than the batch");
        ceiling.stepped(rows(3), Duration::from_millis(30)); // a chunk cut at a view boundary: mostly fixed cost
        assert_eq!(ceiling.tokens(), rows(2048), "a step cut short teaches nothing");
        ceiling.stepped(rows(2048), Duration::from_secs(4)); // deep in a long prompt, rows dearer
        assert_eq!(ceiling.tokens(), rows(512), "a dearer row shrinks the next step");
        ceiling.stepped(rows(100), Duration::from_millis(1500)); // cut short, but it overran the bound
        assert_eq!(ceiling.tokens(), rows(66), "an overrun always teaches");
        ceiling.stepped(rows(1), Duration::from_secs(3));
        assert_eq!(ceiling.tokens(), rows(1), "a row dearer than the bound still steps one token");
    }
}
