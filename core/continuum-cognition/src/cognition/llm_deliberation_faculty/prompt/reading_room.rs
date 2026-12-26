//! How much an act can read, and how much this one does (card 82beca9b): tokens NEW to the engine serving her, at the
//! rate it was measured reading at. The allocation sizes her newest result by the first
//! (`continuum_context::allocation`); her turn's expected occupancy is priced from the second.

use super::*;
use crate::inference::prefill_rate::{MeasuredRate, RateSource};
use crate::inference::turn_bound::ACT_CEILING;

/// What an engine reading at `prefill` reads in the time an act may take, less the seconds her reply takes when both its
/// length and its rate are known. This model's own rate counts, however long ago it was measured: a node whose acts take hours never has
/// one its ladder calls fresh (four samples in an hour), and it is the node this is for. Another model's is no measure of
/// this engine, and an unknown rate is not a small one.
pub(in super::super) fn reads_within(ceiling: std::time::Duration, prefill: MeasuredRate, reply: Option<std::time::Duration>) -> Option<u32> {
    let tps = prefill.tps.filter(|tps| matches!(prefill.source, RateSource::Fresh | RateSource::Stale) && tps.is_finite() && *tps > 0.0)?;
    let reading = match reply {
        Some(reply) => ceiling.saturating_sub(reply),
        None => ceiling,
    };
    Some((reading.as_secs_f64() * tps) as u32) // past u32 saturates: past every window
}

impl LlmDeliberationFaculty {
    /// How many tokens new to `binding`'s engine she can read in one act; `None` while that is unmeasured.
    pub(in super::super) fn reads(&self, binding: &ModelBinding) -> Option<u32> {
        let model = binding.requested_model();
        let reply = LAST_TURN_SHAPE.get(&self.persona_id).map(|shape| shape.output).and_then(|output| {
            let tps = crate::inference::decode_knee::rate_for(model).tps.filter(|tps| tps.is_finite() && *tps > 0.0)?;
            std::time::Duration::try_from_secs_f64(f64::from(output) / tps).ok()
        });
        reads_within(ACT_CEILING, crate::inference::prefill_rate::measured_rate_for(model), reply)
    }

    /// What a prompt with `fresh` tokens new to `binding`'s engine is expected to occupy the lane: their prefill at the
    /// box's measured rate, plus her last output at its measured decode rate. It is THIS prompt's: priced by her last
    /// turn's shape, an act 86,000 tokens long was expected to take 202 s (Delia, the IntelMac, 2026-12-26 11:14Z).
    /// `None` when any term is unmeasured: an absence is not a number. The rates come through the ladder the fill cap
    /// reads (fresh, stale, the box's most conservative, none): what sizes a prompt sizes its wait (card c30a4757).
    pub(in super::super) fn expected_occupancy(&self, binding: &ModelBinding, fresh: usize) -> Option<std::time::Duration> {
        let output = LAST_TURN_SHAPE.get(&self.persona_id).map(|shape| shape.output)?;
        let model = binding.requested_model();
        let prefill_tps = crate::inference::prefill_rate::measured_rate_for(model).tps?;
        let decode_tps = crate::inference::decode_knee::rate_for(model).tps?;
        let input = u32::try_from(fresh).ok()?;
        occupancy_of(TurnShape { input, cached: 0, output }, prefill_tps, decode_tps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a rate nobody measured on this engine (another model's, none, NaN) sizing what she sees; her
    // reply's own time not left for it; or a slow node's last rate not counted, so a result there is shown whole and no act
    // ends (the Intel Mac, 2026-12-26).
    #[test]
    fn she_reads_what_her_engine_was_measured_reading_beside_her_reply() {
        let rate = |tps, source| MeasuredRate { tps: Some(tps), source };
        let reply = std::time::Duration::from_secs(500);
        assert_eq!(reads_within(ACT_CEILING, rate(9.5, RateSource::Fresh), None), Some(42_750));
        assert_eq!(reads_within(ACT_CEILING, rate(9.5, RateSource::Fresh), Some(reply)), Some(38_000));
        assert_eq!(reads_within(ACT_CEILING, rate(9.5, RateSource::Stale), None), Some(42_750), "her engine's last rate");
        for unmeasured in [rate(9.5, RateSource::Conservative), rate(f64::NAN, RateSource::Fresh), MeasuredRate::UNKNOWN] {
            assert_eq!(reads_within(ACT_CEILING, unmeasured, None), None, "{unmeasured:?}");
        }
    }
}
