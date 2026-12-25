//! How long a seat keeps the device while another bucket waits for its memory (IN-PROCESS-LEARNING.md, "The law":
//! learning is time-shared at lesson boundaries).
//!
//! A seat may yield once what it learned covers what a yield costs: loading and seating it again, and the checkpoint
//! it lets go with. All three are the engine's own time on the work, as the engine says it (`Said::Worked`,
//! `Said::Walked`), never a clock of the trainer's. Between the trainer's clocks lay every wait: a Seat told while
//! another lesson's walk was open waited as long as the walk did (1,232 s on the M5, 2026-12-25 21:20Z, for 227 s of
//! work), which made seating look dear, and that lesson's own seat looked as if it had learned the whole while.
//!
//! What is not counted makes a seat stay longer, never shorter: a lesson's context prefill, which nothing says, and
//! the time its stream took to be bound back (`Walked::moving`), which is the node's cost and not hers.

use std::time::Duration;

use crate::inference::learning::{SeatWork, Walked};

/// What the engine worked for one seat since it was loaded.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Tenure {
    /// Loading and seating it, every load of a refit included: what seating it again costs.
    seating: Duration,
    /// Its lessons' own time.
    learned: Duration,
}

/// A seat that learned for at least its tenure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Past {
    pub(super) learned: Duration,
    pub(super) tenure: Duration,
}

impl Tenure {
    /// The engine loaded or seated it. A checkpoint is the engine's cost of letting any seat go, kept beside the seats.
    pub(super) fn worked(&mut self, work: SeatWork, took: Duration) {
        match work {
            SeatWork::Load | SeatWork::Seat => self.seating = self.seating.saturating_add(took),
            SeatWork::Checkpoint => {}
        }
    }

    pub(super) fn walked(&mut self, walked: &Walked) {
        self.learned = self.learned.saturating_add(walked.compute);
    }

    /// Whether what it learned covers seating it and `checkpoint`, the newest one measured on this engine. None
    /// measured yet: seating alone.
    pub(super) fn past(&self, checkpoint: Option<Duration>) -> Option<Past> {
        let tenure = checkpoint.map_or(self.seating, |checkpoint| self.seating.saturating_add(checkpoint));
        (self.learned >= tenure).then_some(Past { learned: self.learned, tenure })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a refit's second load left out of what seating cost, a checkpoint counted into it, binding her
    // stream counted as learning, or a seat past its tenure one lesson early or late.
    #[test]
    fn a_seat_is_past_its_tenure_when_its_lessons_cover_seating_it_and_a_checkpoint() {
        let s = Duration::from_secs;
        let mut tenure = Tenure::default();
        for (work, took) in [(SeatWork::Load, 3), (SeatWork::Load, 2), (SeatWork::Seat, 1), (SeatWork::Checkpoint, 900)] {
            tenure.worked(work, s(took));
        }
        let lesson = Walked { units: 4, visits: 4, beside: 9, compute: s(3), moving: s(700) };
        tenure.walked(&lesson);
        assert_eq!(tenure.past(None), None, "3 s learned of a 6 s seating");
        tenure.walked(&lesson);
        assert_eq!(tenure.past(None), Some(Past { learned: s(6), tenure: s(6) }), "seating alone, no checkpoint measured yet");
        assert_eq!(tenure.past(Some(s(1))), None, "the newest checkpoint is part of what a yield costs");
        tenure.walked(&lesson);
        assert_eq!(tenure.past(Some(s(1))), Some(Past { learned: s(9), tenure: s(7) }));
    }
}
