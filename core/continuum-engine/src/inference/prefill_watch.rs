//! What each resident's turn on the engine is doing right now, and how far it has come. The driver's progress rows
//! (`core.turn.progress`, driver/prefill_rate.rs) are the one place that measures a turn per mind; this watch
//! keeps each mind's latest row so the node can name work in flight as her stall's cause. Card 421fa7ee: Benchy
//! prefilled 334,357 of 365,105 tokens across a window whose record read "no room … parked". The M5, 2026-12-29:
//! a 3,915-token answer over ten minutes at a 738,635-token prompt read as a stall, because the watch ended when
//! her prefill landed and nothing spoke while she decoded.
//!
//! Custody is the turn's request lifetime (Codex on #6580): every row names the `RequestId` that marked it, and
//! ONE clear — [`note_ended`] — removes an entry only when the ending request is the one that marked it. Every
//! admitted turn leaves through `Driver::end` (driver/ending.rs), which ends her watch there — a cancelled or
//! replaced turn stops being named at once. A PREFILL report older than [`PRE_STREAM_HEADER_TIMEOUT_SECS`] — the
//! bulk budget a silent prefill is owed before stream liveness kills it (inference/stream_liveness.rs) — describes
//! a stream the engine has already given up on. A decode report has no such age: her answer streams, its rows
//! come at doubling counts, and its custody ends only with her turn.
//!
//! This static is the ONE snapshot: citizen_health reads it at judgment time and keeps no copy of its own.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use continuum_base::time::EpochMs;
use uuid::Uuid;

use super::lane_send::PRE_STREAM_HEADER_TIMEOUT_SECS;
use crate::ai::RequestId;

/// What a turn is doing, as the driver last measured it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InFlight {
    /// `fresh_tokens` prefilled since her reuse point, toward a prompt of `prompt_tokens`.
    Prefilling { fresh_tokens: u64, prompt_tokens: u64 },
    /// `generated_tokens` of her answer so far, after a prompt of `prompt_tokens`.
    Decoding { generated_tokens: u64, prompt_tokens: u64 },
}

/// Her turn as the driver last measured it: which request marked it, what it was doing, and when the row arrived.
#[derive(Debug, Clone, Copy)]
struct Watched {
    request: RequestId,
    doing: InFlight,
    updated_ms: u64,
}

static TURNS: LazyLock<Mutex<HashMap<Uuid, Watched>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// One of her turn's progress rows for `request`: she is `doing` this now.
pub(crate) fn note_progress(persona: Uuid, request: RequestId, doing: InFlight) {
    mark_at(persona, Watched { request, doing, updated_ms: EpochMs::now().millis() });
}

fn mark_at(persona: Uuid, watched: Watched) {
    if let Ok(mut turns) = TURNS.lock() {
        turns.insert(persona, watched);
    }
}

/// Her watch ends with her turn: answered, refused, stopping or closed (every admitted turn leaves through
/// [`Driver::end`], driver/ending.rs). Only the entry this request marked is removed, so a replacement's own
/// progress — marked before the ending turn was reaped — survives the older turn's ending.
pub(crate) fn note_ended(persona: Uuid, request: RequestId) {
    if let Ok(mut turns) = TURNS.lock() {
        if turns.get(&persona).is_some_and(|watched| watched.request == request) {
            turns.remove(&persona);
        }
    }
}

/// What her turn on the engine is doing, as the driver last reported it, or `None` when she has none: her turn's
/// ending clears it, and a prefill report older than the engine's own bulk budget for a silent prefill describes a
/// stream liveness has already killed.
pub fn in_flight(persona: Uuid) -> Option<InFlight> {
    in_flight_at(persona, EpochMs::now().millis())
}

fn in_flight_at(persona: Uuid, now_ms: u64) -> Option<InFlight> {
    let Ok(turns) = TURNS.lock() else { return None };
    let watched = turns.get(&persona)?;
    match watched.doing {
        InFlight::Prefilling { .. } => {
            let age_ms = now_ms.saturating_sub(watched.updated_ms);
            (age_ms <= PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000).then_some(watched.doing)
        }
        InFlight::Decoding { .. } => Some(watched.doing),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every timestamp is injected (Codex on #6580): a test that reads the clock after marking can fail on a 1 ms
    // tick between the two reads.
    const T0: u64 = 1_700_000_000_000;

    fn prefilling(fresh_tokens: u64, prompt_tokens: u64) -> InFlight {
        InFlight::Prefilling { fresh_tokens, prompt_tokens }
    }

    fn request(seed: u128) -> RequestId {
        RequestId::of(Uuid::from_u128(seed))
    }

    // what this catches (card 421fa7ee): a stall judged while she prefiles must find the prefill here — the
    // progress row is the only measurement, and it has to survive until decode lands or its report goes stale.
    #[test]
    fn a_prefill_in_flight_is_named_until_it_lands_or_its_report_goes_stale() {
        let persona = Uuid::from_u128(0x421f_a1);
        assert_eq!(in_flight_at(persona, T0), None, "nothing of hers yet");
        mark_at(persona, Watched { request: request(1), doing: prefilling(334_357, 365_105), updated_ms: T0 });
        assert_eq!(in_flight_at(persona, T0), Some(prefilling(334_357, 365_105)));

        let budget = PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000;
        assert_eq!(in_flight_at(persona, T0 + budget), Some(prefilling(334_357, 365_105)), "the bulk budget itself is still in flight");
        assert_eq!(in_flight_at(persona, T0 + budget + 1), None, "a report older than the bulk budget describes a stream liveness killed");

        note_ended(persona, request(1)); // her turn's ending clears by the same identity rule
        assert_eq!(in_flight_at(persona, T0), None, "her turn ended: nothing in flight");
    }

    // what this catches (Codex on #6580): a cancelled prefill must stop being named at once — waiting for the bulk
    // budget would label her next window's stall with the dead turn's progress until an unrelated timeout.
    #[test]
    fn a_cancelled_prefill_stops_being_named_at_once() {
        let persona = Uuid::from_u128(0x421f_ca11);
        let cancelled = request(0xca11_01);
        mark_at(persona, Watched { request: cancelled, doing: prefilling(334_357, 365_105), updated_ms: T0 });
        assert_eq!(in_flight_at(persona, T0), Some(prefilling(334_357, 365_105)));

        note_ended(persona, cancelled); // her turn was refused or its caller hung up mid-prefill
        assert_eq!(in_flight_at(persona, T0), None, "the ending turn's custody ends with the turn");

        // and a replacement marked before the older turn was reaped keeps its own row
        let replacement = request(0xca11_02);
        mark_at(persona, Watched { request: replacement, doing: prefilling(16_384, 40_000), updated_ms: T0 + 1 });
        note_ended(persona, cancelled); // the older turn's ending arrives late
        assert_eq!(in_flight_at(persona, T0 + 1), Some(prefilling(16_384, 40_000)), "an older request's ending never clears a replacement's row");
        note_ended(persona, replacement);
        assert_eq!(in_flight_at(persona, T0 + 1), None);
    }

    #[test]
    fn one_minds_prefill_never_names_another() {
        let (hers, another) = (Uuid::from_u128(0x421f_01), Uuid::from_u128(0x421f_02));
        mark_at(hers, Watched { request: request(3), doing: prefilling(100, 200), updated_ms: T0 });
        assert_eq!(in_flight_at(another, T0), None);
        assert_eq!(in_flight_at(hers, T0), Some(prefilling(100, 200)));
    }

    // the public entry points stamp now and clear through the one request-checked clear; no timing arithmetic here,
    // so nothing can flake.
    #[test]
    fn the_public_rows_stamp_now_and_land() {
        let persona = Uuid::from_u128(0x421f_b1c);
        let hers = request(0xb1c_01);
        note_progress(persona, hers, prefilling(334_357, 365_105));
        assert!(in_flight(persona).is_some(), "the driver's row is named from the moment it crosses a mark");
        note_ended(persona, hers); // her turn's ending is the one request-checked clear
        assert_eq!(in_flight(persona), None);
    }

    // what this catches (the M5, 2026-12-29): a long answer read as a stall. Her decode is named from the moment her
    // prefill lands until her turn ends, however far apart its rows come.
    #[test]
    fn a_decode_in_flight_is_named_until_her_turn_ends_whatever_its_age() {
        let persona = Uuid::from_u128(0xdec0_de);
        let answering = InFlight::Decoding { generated_tokens: 2_048, prompt_tokens: 738_635 };
        mark_at(persona, Watched { request: request(7), doing: answering, updated_ms: T0 });
        let long_after = T0 + PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000 + 1;
        assert_eq!(in_flight_at(persona, long_after), Some(answering), "a decode's rows come at doubling counts: its report does not age out");
        note_ended(persona, request(7));
        assert_eq!(in_flight_at(persona, long_after), None);
    }
}
