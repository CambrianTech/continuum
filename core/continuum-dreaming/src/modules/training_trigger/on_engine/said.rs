use super::*;

/// What a `said` reports, by kind alone (no rows or lesson text), for its probe.
pub(super) fn said_kind(said: &Said) -> &'static str {
    use crate::inference::learning::{GenerationOutcome, SeatState, StepOutcome};
    match said {
        Said::Seat { state, .. } => match state {
            SeatState::Measured { .. } => "measured",
            SeatState::Loaded { .. } => "loaded",
            SeatState::Seated { .. } => "seated",
            SeatState::Refused { .. } => "seat_refused",
            SeatState::Kept { .. } => "kept",
            SeatState::Released => "released",
            SeatState::Quarantined { .. } => "quarantined",
        },
        Said::Step { outcome, .. } => match outcome {
            StepOutcome::Learned { .. } => "learned",
            StepOutcome::Unchanged => "unchanged",
            StepOutcome::Uncertain { .. } => "uncertain",
            StepOutcome::TooLong { .. } => "too_long",
            StepOutcome::Refused { .. } => "step_refused",
            StepOutcome::WouldCutHerContext { .. } => "would_cut_her_context",
        },
        Said::Generation { outcome, .. } => match outcome {
            GenerationOutcome::Saved { .. } => "saved",
            GenerationOutcome::Refused { .. } => "generation_refused",
        },
        Said::Committed { .. } => "committed",
    }
}

/// Why the engine refused, kept or quarantined, as it said it; empty for an answer that carries no
/// reason. A refusal said with no reason left the M5's step_refused seats unexplained (2026-11-26).
pub(super) fn why_of(said: &Said) -> &str {
    use crate::inference::learning::{GenerationOutcome, SeatState, StepOutcome};
    match said {
        Said::Seat { state: SeatState::Refused { why } | SeatState::Kept { why } | SeatState::Quarantined { why }, .. }
        | Said::Step { outcome: StepOutcome::Refused { why }, .. }
        | Said::Generation { outcome: GenerationOutcome::Refused { why }, .. } => why,
        _ => "",
    }
}

/// What a learned step or a saved generation counted: the optimizer steps, and a step's loss when
/// native code read one. Nothing for any other answer.
pub(super) fn progress_of(said: &Said) -> (Option<u64>, Option<f64>) {
    use crate::inference::learning::{GenerationOutcome, StepOutcome};
    match said {
        Said::Step { outcome: StepOutcome::Learned { steps, loss }, .. } => (Some(steps.get()), *loss),
        Said::Generation { outcome: GenerationOutcome::Saved { steps, .. }, .. } => (Some(*steps), None),
        Said::Committed { steps, .. } => (Some(*steps), None),
        _ => (None, None),
    }
}

/// The seat a `said` is about.
pub(super) fn seat_of(said: &Said) -> SeatId {
    match said {
        Said::Seat { seat, .. } | Said::Step { seat, .. } | Said::Generation { seat, .. } | Said::Committed { seat, .. } => *seat,
    }
}
