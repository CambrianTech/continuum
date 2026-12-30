//! A turn's progress, as numbers (Cormac, the 5090's 4c3e window, 2026-11-26: a cold 162,435-token prefill was
//! unfinished 854 s after admission and nothing said how fast it went; the M5, 2026-12-29: a 3,915-token answer
//! took ten minutes and nothing said she was decoding). One row each time her fresh prefill or her answer doubles,
//! and one when her prefill lands: tokens and milliseconds so far, so a slow turn can be set beside what shared
//! the engine thread with it. Doubling needs no mark size: a short turn says a few rows, a 162k prefill seventeen.

use super::Phase;
use crate::inference::prefill_watch::{self, InFlight};

/// Whether a count that grew from `before` to `now` passed a power of two.
fn doubled(before: usize, now: usize) -> bool {
    before.checked_ilog2() != now.checked_ilog2()
}

/// After a step of `turn` that began at `from` (`None`: it decoded): her phase, her prompt, the tokens of it reused
/// and the time spent so far are the turn's own.
pub(super) fn observe(turn: &super::Turn, from: Option<usize>) {
    // fresh counts from where she resumed (`spent.reused`), never from what her prompt shares with what she held: a mind
    // with no checkpoint to rewind to restarts at 0 however much she shares (the M5 19:41Z: eccc72f2 shared 174,864 of
    // 175,141, restarted at 0, and every progress row read 0 fresh while she prefilled at ~360 tok/s)
    let (mind, prompt, reused) = (turn.id, turn.rows as u64, turn.spent.reused);
    let doing = match (&turn.phase, from) {
        (Phase::Prefilling { pos }, Some(from)) if doubled(from.saturating_sub(reused), pos.saturating_sub(reused)) => {
            InFlight::Prefilling { fresh_tokens: pos.saturating_sub(reused) as u64, prompt_tokens: prompt }
        }
        // her prefill landed: the row that ends it is the first of her answer
        (Phase::Decoding { generated, .. }, Some(_)) => InFlight::Decoding { generated_tokens: *generated as u64, prompt_tokens: prompt },
        (Phase::Decoding { generated, .. }, None) if generated.is_power_of_two() => {
            InFlight::Decoding { generated_tokens: *generated as u64, prompt_tokens: prompt }
        }
        (Phase::Prefilling { .. } | Phase::Decoding { .. } | Phase::Waiting, _) => return,
    };
    prefill_watch::note_progress(mind.0, turn.req.request, doing);
    let (prefill_ms, decode_ms) = (turn.spent.prefill.as_millis() as u64, turn.spent.decode.as_millis() as u64);
    continuum_base::probe!(class = "core.turn.progress", persona = %mind.0, doing = ?doing, prefill_ms, decode_ms,
        "a turn's prefill or answer doubled, or its prefill landed: its tokens and time so far");
}

#[cfg(test)]
mod tests {
    use super::doubled;

    // what this catches: a progress rule that says nothing for a short turn, or a row at every step of a long one.
    #[test]
    fn a_count_speaks_when_it_passes_a_power_of_two() {
        assert!(doubled(0, 512), "the first step of a prefill speaks");
        assert!(!doubled(512, 1_000));
        assert!(doubled(1_000, 1_024));
        assert!(!doubled(131_072, 200_000));
        assert!(doubled(200_000, 262_144));
        assert!(!doubled(0, 0), "a step that moved nothing says nothing");
    }
}
