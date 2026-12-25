//! Which resident is mid-prefill right now, and how far she has come. The driver's prefill rows
//! (`core.prefill.progress` / `core.prefill.done`, driver/prefill_rate.rs) are the one place that measures a
//! prefill per mind; this watch keeps each mind's latest row so the node can name an in-flight prefill as her
//! stall's cause (card 421fa7ee: Benchy prefilled 334,357 of 365,105 tokens across a window whose record read
//! "no room … parked" on a refusal resumed six minutes earlier — zero completions was a long cold prefill, and
//! nothing said so).
//!
//! Elision is lifecycle plus the engine's own budget, never a timer of its own: [`note_landed`] clears her when
//! the prefill reaches decode, and a report older than [`PRE_STREAM_HEADER_TIMEOUT_SECS`] — the bulk budget a
//! silent prefill is owed before stream liveness kills it (inference/stream_liveness.rs) — describes a stream the
//! engine has already given up on, so it is not in flight.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use continuum_base::time::EpochMs;
use uuid::Uuid;

use super::lane_send::PRE_STREAM_HEADER_TIMEOUT_SECS;

/// Her prefill as the driver last measured it: a progress row's fresh and prompt tokens, and when the row arrived.
#[derive(Debug, Clone, Copy)]
struct Watched {
    fresh_tokens: u64,
    prompt_tokens: u64,
    updated_ms: u64,
}

static PREFILLS: LazyLock<Mutex<HashMap<Uuid, Watched>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// One of her prefill progress rows crossed a mark: she is mid-prefill with `fresh_tokens` of `prompt_tokens`.
pub(crate) fn note_progress(persona: Uuid, fresh_tokens: u64, prompt_tokens: u64) {
    if let Ok(mut prefills) = PREFILLS.lock() {
        prefills.insert(persona, Watched { fresh_tokens, prompt_tokens, updated_ms: EpochMs::now().millis() });
    }
}

/// Her prefill landed in decode: nothing of hers is in flight.
pub(crate) fn note_landed(persona: Uuid) {
    if let Ok(mut prefills) = PREFILLS.lock() {
        prefills.remove(&persona);
    }
}

/// The fresh and prompt tokens of her prefill as the driver last reported them, or `None` when she is not
/// mid-prefill: landed clears it, and a report older than the engine's own bulk budget for a silent prefill
/// describes a stream liveness has already killed.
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

    // what this catches (card 421fa7ee): a stall judged while she prefiles must find the prefill here — the
    // progress row is the only measurement, and it has to survive until decode lands or its report goes stale.
    #[test]
    fn a_prefill_in_flight_is_named_until_it_lands_or_its_report_goes_stale() {
        let persona = Uuid::from_u128(0x421f);
        assert_eq!(in_flight(persona), None, "nothing of hers yet");
        note_progress(persona, 334_357, 365_105);
        assert_eq!(in_flight(persona), Some((334_357, 365_105)));

        let now = EpochMs::now().millis();
        let budget = PRE_STREAM_HEADER_TIMEOUT_SECS * 1_000;
        assert_eq!(in_flight_at(persona, now + budget), Some((334_357, 365_105)), "the bulk budget itself is still in flight");
        assert_eq!(in_flight_at(persona, now + budget + 1), None, "a report older than the bulk budget describes a stream liveness killed");

        note_landed(persona);
        assert_eq!(in_flight(persona), None, "decode landed: nothing in flight");
    }

    #[test]
    fn one_minds_prefill_never_names_another() {
        let (hers, another) = (Uuid::from_u128(0x421f_01), Uuid::from_u128(0x421f_02));
        note_progress(hers, 100, 200);
        assert_eq!(in_flight(another), None);
        assert_eq!(in_flight(hers), Some((100, 200)));
    }
}