//! A prefill's rate, as a number (Cormac, the 5090's 4c3e window, 2026-11-26: a cold 162,435-token
//! prefill was unfinished 854 s after admission and nothing said how fast it went). One row each time a
//! prefill crosses a mark, and one when it lands: fresh tokens and milliseconds so far, so a slow prefill
//! can be set beside the learning jobs (`learning.job`) that shared the engine thread with it.

use super::Phase;

/// How many fresh tokens between progress rows: a 162k prefill says ten rows, a short one none.
const MARK: usize = 16_384;

/// After a step of `turn` that began at `from` (`None`: it decoded): her phase, her prompt, the tokens of it reused
/// and the time spent prefilling so far are the turn's own.
pub(super) fn observe(turn: &super::Turn, from: Option<usize>) {
    // fresh counts from where she resumed (`spent.reused`), never from what her prompt shares with what she held: a mind
    // with no checkpoint to rewind to restarts at 0 however much she shares (the M5 19:41Z: eccc72f2 shared 174,864 of
    // 175,141, restarted at 0, and every progress row read 0 fresh while she prefilled at ~360 tok/s)
    let (mind, phase, prompt, reused, spent) = (turn.id, &turn.phase, turn.prompt.len(), turn.spent.reused, turn.spent.prefill);
    let Some(from) = from else { return };
    let ms = spent.as_millis() as u64;
    match phase {
        Phase::Prefilling { pos } if from / MARK != pos / MARK => {
            let fresh = pos.saturating_sub(reused) as u64;
            crate::inference::prefill_watch::note_progress(mind.0, turn.req.request, fresh, prompt as u64);
            continuum_base::probe!(class = "core.prefill.progress", persona = %mind.0, fresh, ms, prompt = prompt as u64,
                "a prefill crossed a mark: its fresh tokens and time so far");
        }
        Phase::Decoding { .. } => {
            let fresh = prompt.saturating_sub(reused) as u64;
            crate::inference::prefill_watch::note_ended(mind.0, turn.req.request);
            continuum_base::probe!(class = "core.prefill.done", persona = %mind.0, fresh, ms, prompt = prompt as u64,
                "a prefill landed: its fresh tokens and time");
        }
        Phase::Prefilling { .. } | Phase::Waiting => {}
    }
}
