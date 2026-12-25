//! Which resident is mid-prefill right now, and how far she has come. The driver's prefill rows
//! (`core.prefill.progress` / `core.prefill.done`, driver/prefill_rate.rs) are the one place that measures a
//! prefill per mind; this watch keeps each mind's latest row so the node can name an in-flight prefill as her
//! stall's cause (card 421fa7ee: Benchy prefilled 334,357 of 365,105 tokens across a window whose record read
//! "no room … parked" on a refusal resumed six minutes earlier — zero completions was a long cold prefill, and
//! nothing said so).
//!
//! Custody is the turn's request lifetime (Cormac on #6580): every progress row names the `RequestId` that marked
//! it, and ONE clear — [`note_ended`] — removes an entry only when the ending request is the one that marked it.
//! Both terminal events call it: a decode landing (driver/prefill_rate.rs) clears hers earlier, and every admitted
//! turn leaves through `Driver::end` (driver/ending.rs), which ends her watch there — a cancelled or replaced
//! prefill stops being named at once, never until an unrelated timeout. A report older than
//! [`PRE_STREAM_HEADER_TIMEOUT_SECS`] — the bulk budget a silent prefill is owed before stream liveness kills it
//! (inference/stream_liveness.rs) — describes a stream the engine has already given up on; that budget is a
//! backstop now, since every terminal path clears custody itself.
//!
//! This static is the ONE prefill snapshot: citizen_health reads it at judgment time and keeps no copy of its
//! own (no second global mutex for engine and health).

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use continuum_base::time::EpochMs;
use uuid::Uuid;

use super::lane_send::PRE_STREAM_HEADER_TIMEOUT_SECS;
use crate::ai::RequestId;

/// Her prefill as the driver last measured it: which request marked it, a progress row's fresh and prompt tokens,
/// and when the row arrived.
#[derive(Debug, Clone, Copy)]
struct Watched {
    request: RequestId,
    fresh_tokens: u64,
    prompt_tokens: u64,
    updated_ms: u64,
}

static PREFILLS: LazyLock<Mutex<HashMap<Uuid, Watched>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// One of her prefill progress rows crossed a mark for `request`: she is mid-prefill with `fresh_tokens` of
/// `prompt_tokens`.
pub(crate) fn note_progress(persona: Uuid, request: RequestId, fresh_tokens: u64, prompt_tokens: u64) {
    let watched = Watched { request, fresh_tokens, prompt_tokens, updated_ms: EpochMs::now().millis() };
    mark_at(persona, watched);
}

fn mark_at(persona: Uuid, watched: Watched) {
    if let Ok(mut prefills) = PREFILLS.lock() {
        prefills.insert(persona, watched);
    }
}

/// Her watch ends — her prefill landed in decode (driver/prefill_rate.rs), or her turn ended: answered, refused,
/// stopping or closed (every admitted turn leaves through [`Driver::end`], driver/ending.rs). Only the entry this
/// request marked is removed, so a replacement's own progress — marked before the ending turn was reaped — survives
/// the older turn's ending.
pub(crate) fn note_ended(persona: Uuid, request: RequestId) {
    if let Ok(mut prefills) = PREFILLS.lock() {
        if prefills.get(&persona).is_some_and(|watched| watched.request == request) {
            prefills.remove(&persona);
        }
    }
}

/// The fresh and prompt tokens of her prefill as the driver last reported them, or `None` when she is not
/// mid-prefill: her turn's ending or a decode landing clears it, and a report older than the engine's own bulk
/// budget for a silent prefill describes a stream liveness has already killed.
pub fn in_flight(persona: Uuid) -> Option<(u64, u64)> {
    in_flight_at(persona, EpochMs::now().millis())
}

fn in_flight_at(persona: Uuid, now_ms: u64) -> Option<(u64, u64)> {
    let Ok(prefills) = PREFILLS.lock() else { return None };
    let watched = prefills.get(&persona)?;
    let age_ms = now_ms.saturating_sub(watched.updated_ms);
    (age_ms <= PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000).then_some((watched.fresh_tokens, watched.prompt_tokens))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every timestamp is injected (Cormac on #6580): a test that reads the clock after marking can fail on a 1 ms
    // tick between the two reads.
    const T0: u64 = 1_700_000_000_000;

    fn request(seed: u128) -> RequestId {
        RequestId::of(Uuid::from_u128(seed))
    }

    // what this catches (card 421fa7ee): a stall judged while she prefiles must find the prefill here — the
    // progress row is the only measurement, and it has to survive until decode lands or its report goes stale.
    #[test]
    fn a_prefill_in_flight_is_named_until_it_lands_or_its_report_goes_stale() {
        let persona = Uuid::from_u128(0x421f_a1);
        assert_eq!(in_flight_at(persona, T0), None, "nothing of hers yet");
        mark_at(persona, Watched { request: request(1), fresh_tokens: 334_357, prompt_tokens: 365_105, updated_ms: T0 });
        assert_eq!(in_flight_at(persona, T0), Some((334_357, 365_105)));

        let budget = PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000;
        assert_eq!(in_flight_at(persona, T0 + budget), Some((334_357, 365_105)), "the bulk budget itself is still in flight");
        assert_eq!(in_flight_at(persona, T0 + budget + 1), None, "a report older than the bulk budget describes a stream liveness killed");

        note_ended(persona, request(1)); // the decode landing clears by the same identity rule
        assert_eq!(in_flight_at(persona, T0), None, "decode landed: nothing in flight");
    }

    // what this catches (Cormac on #6580): a cancelled prefill must stop being named at once — waiting for the bulk
    // budget would label her next window's stall with the dead turn's progress until an unrelated timeout.
    #[test]
    fn a_cancelled_prefill_stops_being_named_at_once() {
        let persona = Uuid::from_u128(0x421f_ca11);
        let cancelled = request(0xca11_01);
        mark_at(persona, Watched { request: cancelled, fresh_tokens: 334_357, prompt_tokens: 365_105, updated_ms: T0 });
        assert_eq!(in_flight_at(persona, T0), Some((334_357, 365_105)));

        note_ended(persona, cancelled); // her turn was refused or its caller hung up mid-prefill
        assert_eq!(in_flight_at(persona, T0), None, "the ending turn's custody ends with the turn");

        // and a replacement marked before the older turn was reaped keeps its own row
        let replacement = request(0xca11_02);
        mark_at(persona, Watched { request: replacement, fresh_tokens: 16_384, prompt_tokens: 40_000, updated_ms: T0 + 1 });
        note_ended(persona, cancelled); // the older turn's ending arrives late
        assert_eq!(in_flight_at(persona, T0 + 1), Some((16_384, 40_000)), "an older request's ending never clears a replacement's row");
        note_ended(persona, replacement);
        assert_eq!(in_flight_at(persona, T0 + 1), None);
    }

    #[test]
    fn one_minds_prefill_never_names_another() {
        let (hers, another) = (Uuid::from_u128(0x421f_01), Uuid::from_u128(0x421f_02));
        mark_at(hers, Watched { request: request(3), fresh_tokens: 100, prompt_tokens: 200, updated_ms: T0 });
        assert_eq!(in_flight_at(another, T0), None);
        assert_eq!(in_flight_at(hers, T0), Some((100, 200)));
    }

    // the public entry points stamp now and clear through the one request-checked clear; no timing arithmetic here,
    // so nothing can flake.
    #[test]
    fn the_public_rows_stamp_now_and_land() {
        let persona = Uuid::from_u128(0x421f_b1c);
        let hers = request(0xb1c_01);
        note_progress(persona, hers, 334_357, 365_105);
        assert!(in_flight(persona).is_some(), "the driver's row is named from the moment it crosses a mark");
        note_ended(persona, hers); // decode landing and turn ending are the same request-checked clear
        assert_eq!(in_flight(persona), None);
    }
}
