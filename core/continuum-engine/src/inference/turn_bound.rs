//! The bound a turn is owed on the lane — sized from the MEASURED work, never a constant.
//!
//! The law (Joel, 2026-09-20: "timeouts are where AIs ruin a project"): a bound is sized
//! from the measured work, and BUSY IS NOT DEAD. Two fixed bounds shorter than a slow
//! box's prefill killed live turns and read them as dead (card ba82d0a0):
//!
//! - [`crate::inference::lane_send::PRE_STREAM_HEADER_TIMEOUT_SECS`] (300 s) — the wait
//!   for response headers after the POST, and the SSE stream's queue budget before the
//!   slot shows any work.
//! - [`crate::inference::airc_remote::transport::REMOTE_INFERENCE_DEADLINE`] (600 s) — a
//!   remote turn, end to end.
//!
//! Measured on the M5 the night this landed (`inference.prefill.complete`):
//! `total=27547 cached=0 fresh=27547 ingest_ms=389376 ingest_tok_per_s=70` and
//! `total=30672 cached=0 ingest_ms=331447 ingest_tok_per_s=92` — 331–389 s before the
//! first byte on the serving node itself, past the 300 s pre-stream bound. The IntelMac
//! prefills at ~25 tok/s: a 30k prompt is ~1200 s before the first byte, past both.
//!
//! The mind already computes what a turn is expected to cost
//! (`LlmDeliberationFaculty::expected_occupancy`: the uncached prompt at this box's
//! measured prefill rate plus her last output at its measured decode rate). This module
//! turns that expectation into the turn's bound ([`from_expectation`]) — it rides the
//! request as `TextGenerationRequest::turn_bound`, across the wire too, so the SERVING
//! peer's lane honours it — and applies it at every waiting seam ([`effective_bound`]).
//! The constants keep their names and their job (releasing ETERNAL holds); they become
//! FLOORS. Nothing here shortens a wait.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What made an expectation. Each predictor's overrun is measured against its own
/// predictions: a mind's turn (her last shape at this box's rates) and a remote seat's
/// beacon (its median wait plus decode) miss by different amounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Predictor {
    /// `LlmDeliberationFaculty::expected_occupancy`: a mind's next turn on this box.
    Turn,
    /// `airc_remote::seat_deadline::seat_service_estimate`: a remote seat's service time.
    Seat,
}

/// The worst measured overrun per predictor: actual / expected, as f64 bits. Positive
/// f64s order the same as their bits, so `fetch_max` keeps the running maximum without a
/// lock; zero bits = nothing measured yet. The expectation is a median-shaped estimate,
/// so turns run past it (a co-tenant's prefill queued ahead, the EMA's variance); the
/// bound covers the worst this box has actually seen, never an assumed multiple.
static WORST_OVERRUN: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

fn slot(predictor: Predictor) -> &'static AtomicU64 {
    match predictor {
        Predictor::Turn => &WORST_OVERRUN[0],
        Predictor::Seat => &WORST_OVERRUN[1],
    }
}

/// Record one finished piece of work against what its predictor expected. A zero
/// expectation predicted nothing and is not a ratio.
pub fn record_overrun(predictor: Predictor, expected: Duration, actual: Duration) {
    if expected.is_zero() {
        return;
    }
    let ratio = actual.as_secs_f64() / expected.as_secs_f64();
    if ratio.is_finite() && ratio > 0.0 {
        slot(predictor).fetch_max(ratio.to_bits(), Ordering::Relaxed);
    }
}

/// The worst overrun measured for `predictor`; `None` before its first record.
pub fn worst_overrun(predictor: Predictor) -> Option<f64> {
    let bits = slot(predictor).load(Ordering::Relaxed);
    (bits != 0).then(|| f64::from_bits(bits))
}

/// PURE: the bound for `expected` given the worst overrun measured. Never below the
/// expectation itself, never past [`ACT_CEILING`] unless the expectation is. Before any
/// overrun is measured the bound is the ceiling: the bound only releases an eternal hold,
/// so a high one costs nothing and a guessed low one kills a live turn (card ba82d0a0).
pub fn bound_with(expected: Option<Duration>, worst: Option<f64>) -> Option<Duration> {
    let expected = expected.filter(|e| !e.is_zero())?;
    let ceiling = ACT_CEILING.max(expected);
    let bound = match worst {
        // past Duration's range is past any ceiling
        Some(worst) => Duration::try_from_secs_f64(expected.as_secs_f64() * worst).map_or(ceiling, |b| b.min(ceiling)),
        None => ceiling,
    };
    Some(bound.max(expected))
}

/// The cap on a stalled HTTP stream's wait (`sse_stream`) and on how far a seat's measured service time may RAISE a
/// remote request's deadline: 75 minutes, the old act floor's 25 minutes times its three checkpoints (card 6f3218ed).
/// The act itself has no deadline any more (2026-12-13); these adapter-edge waits are the next to become events.
// derived-or-floor: a ceiling inherited from the deleted act floor; it only ENDS an adapter wait.
pub const ACT_CEILING: std::time::Duration = std::time::Duration::from_secs(75 * 60);

/// Which candidate a waiting seam ended up bound by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoundSource {
    /// The constant floor governed: the request carried no turn bound, or one below it.
    Floor,
    /// The request's own bound governed: the measured expectation with headroom.
    TurnBound,
    /// The serving seat's own measured service time governed (its beacon's lane wait
    /// plus decode at its measured rate), above both the floor and the turn bound.
    SeatMeasured,
}

impl BoundSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Floor => "floor",
            Self::TurnBound => "turn_bound",
            Self::SeatMeasured => "seat_measured",
        }
    }
}

/// A turn's bound from its expected occupancy and the worst turn overrun this box has
/// measured ([`bound_with`]). `None` in = `None` out — an absence is not a number, and
/// the floor then governs alone. A zero expectation is an absence too.
pub fn from_expectation(expected: Option<Duration>) -> Option<Duration> {
    bound_with(expected, worst_overrun(Predictor::Turn))
}

/// PURE: the bound in force at a waiting seam. The floor is a FLOOR: a turn bound below
/// it never tightens the wait (the floor's job is releasing eternal holds, and a small
/// expectation is still a guess), and a turn bound above it IS the wait — the measured
/// work, not the constant, decides when busy becomes dead.
pub fn effective_bound(floor: Duration, turn_bound: Option<Duration>) -> Duration {
    effective_bound_with_source(floor, turn_bound).0
}

/// [`effective_bound`] with the winner named, for the tripped receipt.
pub fn effective_bound_with_source(
    floor: Duration,
    turn_bound: Option<Duration>,
) -> (Duration, BoundSource) {
    match turn_bound {
        Some(bound) if bound > floor => (bound, BoundSource::TurnBound),
        _ => (floor, BoundSource::Floor),
    }
}



/// The receipt when a bound trips: what bound, who set it, what the mind expected, and
/// where. `at` names the waiting seam (`pre_stream_headers`, `stream_queue`,
/// `remote_deadline`); `name` is the lane / model / peer the turn was on. A row whose
/// lane was busy, not dead, says the bound was undersized — that is the number to fix.
pub fn probe_tripped(
    at: &'static str,
    name: &str,
    bound: Duration,
    source: BoundSource,
    turn_bound: Option<Duration>,
) {
    continuum_base::probe!(
        class = "inference.bound.tripped",
        at = at,
        name = name,
        bound_secs = bound.as_secs(),
        source = source.as_str(),
        turn_bound_secs = turn_bound.map(|b| b.as_secs()).unwrap_or(0), // unwrap_or: 0 = the request carried no bound; the floor governed alone
        // the worst overruns the bounds were stretched by; absent = unmeasured, so the ceiling governed
        turn_overrun = ?worst_overrun(Predictor::Turn),
        seat_overrun = ?worst_overrun(Predictor::Seat),
        "a wait bound tripped — the turn reads as dead from here; if the lane was busy, the bound was undersized"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOOR: Duration = Duration::from_secs(300);

    // what this catches (card ba82d0a0): a floor is a FLOOR. No turn bound → the floor;
    // a turn bound below the floor → the floor (a small expectation never tightens a
    // wait); a turn bound above → the turn bound (the measured work decides when busy
    // becomes dead). A regression to a fixed 300 s kills a 30k prompt on a 25 tok/s box.
    #[test]
    fn the_floor_governs_without_or_below_a_turn_bound_and_the_turn_bound_above_it() {
        assert_eq!(effective_bound(FLOOR, None), FLOOR);
        assert_eq!(effective_bound(FLOOR, Some(Duration::from_secs(120))), FLOOR);
        assert_eq!(effective_bound(FLOOR, Some(FLOOR)), FLOOR, "equal is the floor, named as such");
        let long = Duration::from_secs(2_400);
        assert_eq!(effective_bound(FLOOR, Some(long)), long);
        assert_eq!(effective_bound_with_source(FLOOR, None).1, BoundSource::Floor);
        assert_eq!(effective_bound_with_source(FLOOR, Some(FLOOR)).1, BoundSource::Floor);
        assert_eq!(effective_bound_with_source(FLOOR, Some(long)).1, BoundSource::TurnBound);
    }


    // what this catches: the bound is the expectation stretched by the worst overrun
    // MEASURED, never an assumed multiple; before any measurement it is the eternal-hold
    // ceiling, never a guessed low bound (ba82d0a0: a 30k prompt at 25 tok/s killed at
    // 300 s); it never falls below the expectation, and an absence stays an absence.
    #[test]
    fn a_turn_bound_is_the_expectation_times_its_worst_measured_overrun() {
        assert_eq!(bound_with(None, Some(3.0)), None);
        assert_eq!(bound_with(Some(Duration::ZERO), None), None);
        let expected = Duration::from_secs(1_280); // 30k uncached at 25 tok/s + 800 out at 10 tok/s
        assert_eq!(bound_with(Some(expected), None), Some(ACT_CEILING), "unmeasured: the ceiling");
        assert_eq!(bound_with(Some(expected), Some(1.5)), Some(Duration::from_secs(1_920)));
        assert_eq!(bound_with(Some(expected), Some(0.5)), Some(expected), "never below the expectation");
        assert_eq!(bound_with(Some(expected), Some(1e300)), Some(ACT_CEILING), "past range is the ceiling");
        let huge = ACT_CEILING * 2;
        assert_eq!(bound_with(Some(huge), None), Some(huge), "an expectation past the ceiling is its own bound");
    }

    // what this catches: the recorded overrun is the running MAXIMUM per predictor (a turn
    // and a seat miss by different amounts), and a zero expectation records nothing.
    // Uses the Seat slot only; no other test in this binary records against it.
    #[test]
    fn the_worst_overrun_is_a_running_maximum_per_predictor() {
        let s = Duration::from_secs;
        record_overrun(Predictor::Seat, Duration::ZERO, s(9));
        assert_eq!(worst_overrun(Predictor::Seat), None);
        record_overrun(Predictor::Seat, s(100), s(130));
        record_overrun(Predictor::Seat, s(100), s(110));
        assert_eq!(worst_overrun(Predictor::Seat), Some(1.3));
        record_overrun(Predictor::Seat, s(10), s(25));
        assert_eq!(worst_overrun(Predictor::Seat), Some(2.5));
    }
}
