//! A mind's OUTPUT need, per activity: how much one generation of hers writes (think and answer),
//! measured from what she wrote, cuts read as lower bounds. An act's answer is a tool call and a
//! dream's is a lesson, so each [`Activity`] has its own need, read by the one estimator
//! ([`super::need`]). The window demand (how much she needs to read) is the parent's.

use super::need::{answer_need, p90, reasoning_at_least};
use super::*;

/// Her measured reply size, within the class.
const EMISSION_FILE: &str = "emission.json";
/// Her dreams' measured distillation size, within the class.
const DISTILL_EMISSION_FILE: &str = "distill-emission.json";

/// What a registry's output need measures. An act's answer is a tool call; a dream's is a lesson,
/// so each has its own measured need, read by the one estimator ([`WorkingSetRegistry::need_of`]).
/// A distillation sized as her act spent the act's room thinking and wrote no lesson: the M5,
/// 2026-11-29, 124 dream passes in 70 min with nothing published, every generation stopped at a
/// cap of 150-207 tokens, 101 of 293 with no text (card cec2c526).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Activity {
    #[default]
    Act,
    Distill,
}

impl Activity {
    pub(super) fn emission_file(self) -> &'static str {
        match self {
            Self::Act => EMISSION_FILE,
            Self::Distill => DISTILL_EMISSION_FILE,
        }
    }
}

/// The process's registry of dream distillations: the same type as [`global`], measuring
/// [`Activity::Distill`], persisted beside her act need in her own file.
pub fn distillations() -> WorkingSetRegistry {
    static DISTILLATIONS: std::sync::OnceLock<WorkingSetRegistry> = std::sync::OnceLock::new();
    DISTILLATIONS.get_or_init(|| WorkingSetRegistry::new().measuring(Activity::Distill)).clone()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonaEmission {
    /// High-water mark, in tokens, of a completed generation: the sum of its channels as
    /// measured. A turn cut at its cap records what it wrote; that its true demand is higher is
    /// the answer ring's bound ([`Self::answer_samples`]), never a factor here.
    pub peak_tokens: u32,
    /// The most recent observation — the peak's honest companion.
    pub last_tokens: u32,
    /// Wall clock of the most recent observation.
    pub last_seen_ms: u64,
    /// Observation count — what lets a reader judge how much to trust the peak.
    pub turns: u64,
    /// The last [`NEED_SAMPLES`] turns' reasoning tokens, a ring (`need_turns` is the
    /// cursor). A file from before this field loads zeros with `need_turns` 0 — no
    /// need measured, never a zero need.
    #[serde(default)]
    pub reasoning_samples: [u32; NEED_SAMPLES],
    /// The last [`NEED_SAMPLES`] turns' answer tokens, the same ring: exact when she ended it,
    /// a bound when the cap cut it ([`EmissionStop::CutMidAnswer`]; an untagged slot reads exact).
    #[serde(default)]
    pub answer_samples: [ChannelSample; NEED_SAMPLES],
    /// Turns recorded into the rings (saturating). `0` = no need measured yet.
    #[serde(default)]
    pub need_turns: u32,
    /// The last [`NEED_SAMPLES`] thinks cut before they ended (`CutMidThought`,
    /// `ThinkBudgetHit`): each a lower bound on her reasoning need, never a measurement, so
    /// they stay out of the landed rings ([`OutputNeed::reasoning_at_least`]). A ring with
    /// `cut_count` as its cursor; a file written before cuts were kept has none, which is
    /// what it recorded.
    #[serde(default)]
    pub cut_samples: [u32; NEED_SAMPLES],
    /// The observation (`turns`) each cut was recorded at: a cut counts only while it is
    /// among her last [`NEED_SAMPLES`] turns, so an old cut ages out and the bound can fall.
    #[serde(default)]
    pub cut_at_turn: [u64; NEED_SAMPLES],
    /// Cuts recorded into the cut ring (saturating).
    #[serde(default)]
    pub cut_count: u32,
}

/// Her think-only cuts among her last [`NEED_SAMPLES`] observations (`turns` counts the observation
/// a cut was recorded at before it increments), so an old cut ages out and the bound can fall.
fn recent_cuts(e: &PersonaEmission) -> Vec<u32> {
    (0..(e.cut_count as usize).min(NEED_SAMPLES))
        .filter(|&slot| e.turns.saturating_sub(e.cut_at_turn[slot]) <= NEED_SAMPLES as u64)
        .map(|slot| e.cut_samples[slot])
        .collect()
}

/// One completed generation's measured output, as the registry records it: the server's
/// output count, the share of it the reasoning channel took, and where it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeasuredEmission {
    pub output_tokens: u32,
    pub reasoning_tokens: u32,
    pub stop: EmissionStop,
}

impl MeasuredEmission {
    pub fn new(output_tokens: u32, reasoning_tokens: u32, stop: EmissionStop) -> Self {
        Self { output_tokens, reasoning_tokens, stop }
    }
}

impl WorkingSetRegistry {
    /// Record one completed generation's measured output for `persona`.
    ///
    /// `output_tokens` is the SERVER's count (`usage.output_tokens`) — reasoning
    /// tokens included, never an estimate; `reasoning_tokens` is the share of it the
    /// reasoning channel took (the faculty apportions the server's count by channel
    /// bytes), so the answer is the remainder. `stop` says where it ended
    /// ([`EmissionStop`]): a landed generation records verbatim; a cut inside the
    /// answer records the think verbatim and the answer as its lower bound (censored,
    /// [`PersonaEmission::answer_samples`]); a cut inside the think records the peak
    /// verbatim and is not a need sample. The peak is always the sum of the channels as
    /// measured. Zero-token completions
    /// are the empty-completion fault's territory, not a data point to drag the peak with.
    /// Returns this exact measurement even when persistence fails, so concern-owned
    /// demand can retain its evidence without racing a later registry observation.
    pub fn record_emission(&self, persona: Uuid, measured: MeasuredEmission, now_ms: u64) -> Option<PersonaEmission> {
        if measured.output_tokens == 0 {
            return None;
        }
        let updated = self.record_emission_in_memory(persona, measured, now_ms);
        // Same persistence contract as demand: every observation, atomic, best-effort
        // — a restart is a pause, and a mind must not re-earn its reply size per boot.
        self.persist(persona, self.activity.emission_file(), serde_json::to_vec(&updated).map_err(std::io::Error::from), "emission"); // BOUNDARY: disk — the per-persona emission.json durable format
        Some(updated)
    }

    /// How much of a past peak survives each new observation (7/8).
    ///
    /// The peak must be able to FALL, or one loud turn is a one-way ratchet to the
    /// ceiling (see [`Self::record_emission_in_memory`]). 7/8 per observation is ~16 turns
    /// to forget a measurement that was never real — fast enough that a poisoned record
    /// heals within a work session, slow enough that a citizen who genuinely writes long
    /// replies keeps her room across the quiet turns between them.
    ///
    /// Expressed as a ratio on integers rather than a float: this value is persisted and
    /// compared, and a rounding difference between platforms would make two nodes disagree
    /// about the same citizen's reply size.
    const PEAK_DECAY_NUM: u32 = 7;
    const PEAK_DECAY_DEN: u32 = 8;

    /// The in-memory half of [`Self::record_emission`], without the disk write —
    /// same split (and same reason) as [`Self::record_in_memory`].
    pub fn record_emission_in_memory(&self, persona: Uuid, measured: MeasuredEmission, now_ms: u64) -> PersonaEmission {
        let MeasuredEmission { output_tokens, reasoning_tokens, stop } = measured;
        let reasoning = reasoning_tokens.min(output_tokens);
        let answer = output_tokens - reasoning;
        // The peak is the SUM of the channels as measured. A cut inside the answer is censored
        // evidence of that channel (her need is above what she wrote): a bound in the answer
        // ring, read by the one censored estimator (`need::answer_need`), never a factor.
        let answer_sample = match stop {
            EmissionStop::CutMidAnswer => ChannelSample::AtLeast { at_least: answer },
            EmissionStop::Landed | EmissionStop::CutMidThought | EmissionStop::ThinkBudgetHit { .. } | EmissionStop::Unanswered { .. } => {
                ChannelSample::Exact(answer)
            }
        };
        let observed = output_tokens;
        let push_need = |e: &mut PersonaEmission| {
            // A turn that said nothing is no sample of her need at all ([`EmissionStop::Unanswered`]).
            if matches!(stop, EmissionStop::Unanswered { .. }) {
                return;
            }
            // A think-only cut is not a sample of her need ([`EmissionStop::CutMidThought`]):
            // it is a lower bound on it, kept in its own ring at the turn it happened.
            if matches!(stop, EmissionStop::CutMidThought | EmissionStop::ThinkBudgetHit { .. }) {
                let slot = (e.cut_count as usize) % NEED_SAMPLES;
                e.cut_samples[slot] = reasoning;
                e.cut_at_turn[slot] = e.turns;
                e.cut_count = e.cut_count.saturating_add(1);
                return;
            }
            let slot = (e.need_turns as usize) % NEED_SAMPLES;
            e.reasoning_samples[slot] = reasoning;
            e.answer_samples[slot] = answer_sample;
            e.need_turns = e.need_turns.saturating_add(1);
        };
        *self
            .emitted
            .entry(persona)
            .and_modify(|e| {
                push_need(&mut *e);
                // A RECENT high-water mark, not an eternal one. `.max()` alone is a
                // one-way ratchet: a mid-answer cut once recorded its answer at DOUBLE, so a single truncated
                // turn pinned the peak at twice the cap forever, the reserve derived from
                // it saturates at the ceiling, and — because this file is persisted so a
                // mind "must not re-earn its reply size per boot" — the poisoned value
                // outlives every restart. Measured 2026-09-18 (Cormac): emission.json
                // holding peak_tokens 16384 for a citizen whose real replies are a few
                // hundred tokens, reserving half her window against a reply she would
                // never write until she had 297 tokens of context left and answered
                // "As an AI assistant" when asked who she was.
                //
                // Decaying by PEAK_DECAY_NUM/PEAK_DECAY_DEN each observation keeps both
                // properties that mattered: a genuine large reply still takes the peak
                // instantly, and a peak that was
                // never real fades on its own — so poisoned records SELF-HEAL over a few
                // dozen turns with no migration and no operator step.
                e.peak_tokens = observed.max(
                    e.peak_tokens
                        .saturating_mul(Self::PEAK_DECAY_NUM)
                        / Self::PEAK_DECAY_DEN,
                );
                e.last_tokens = observed;
                e.last_seen_ms = now_ms;
                e.turns += 1;
            })
            .or_insert_with(|| {
                let mut e = PersonaEmission {
                    peak_tokens: observed,
                    last_tokens: observed,
                    last_seen_ms: now_ms,
                    turns: 1,
                    reasoning_samples: [0; NEED_SAMPLES],
                    answer_samples: [ChannelSample::default(); NEED_SAMPLES],
                    need_turns: 0,
                    cut_samples: [0; NEED_SAMPLES],
                    cut_at_turn: [0; NEED_SAMPLES],
                    cut_count: 0,
                };
                push_need(&mut e);
                e
            })
    }

    /// This persona's observed reply size, for the reserve derivation and the glass box.
    pub(crate) fn emission_of(&self, persona: Uuid) -> Option<PersonaEmission> {
        self.emitted.get(&persona).map(|e| *e.value())
    }

    /// What ONE turn of this mind needs to generate, per channel — `None` until a turn has
    /// landed (a legacy `emission.json` without the rings reads `None` too). Unknown is not
    /// zero: the caller falls back to the cold prior. Any measured turn is used as measured;
    /// how far to trust few turns is the claim's (`OutputNeed::turns`), never a bar here.
    pub fn need_of(&self, persona: Uuid) -> Option<OutputNeed> {
        let e = self.emission_of(persona)?;
        if e.need_turns == 0 {
            return None;
        }
        let filled = (e.need_turns as usize).min(NEED_SAMPLES);
        let landed = &e.reasoning_samples[..filled];
        let reasoning = p90(landed);
        let (answer, answer_at_least) = answer_need(&e.answer_samples[..filled]);
        Some(OutputNeed {
            reasoning,
            answer,
            turns: e.need_turns.min(NEED_SAMPLES as u32),
            reasoning_at_least: reasoning_at_least(landed, &recent_cuts(&e), reasoning),
            answer_at_least,
        })
    }

    /// Her need in this registry's activity, or before her first landed sample here, `prior` (the
    /// need she measured in another activity) with this activity's own recorded cuts raising its
    /// think. A think-only cut is no landed sample, so without this a distillation that only ever
    /// cut in its think would be sized from her act forever (card cec2c526).
    pub fn need_over(&self, persona: Uuid, prior: OutputNeed) -> OutputNeed {
        if let Some(own) = self.need_of(persona) {
            return own;
        }
        let Some(e) = self.emission_of(persona) else {
            return prior;
        };
        let raised = reasoning_at_least(&[], &recent_cuts(&e), prior.reasoning);
        OutputNeed { reasoning_at_least: raised.max(prior.reasoning_at_least), ..prior }
    }

    /// Her need, or, before her own first landed turn, the need the minds on this node measured
    /// (each channel's median across them): a measurement, never a prior. `None` only on a node
    /// where no mind has landed a turn.
    pub fn need_or_pooled(&self, persona: Uuid) -> Option<OutputNeed> {
        self.need_of(persona).or_else(|| self.pooled_need())
    }

    fn pooled_need(&self) -> Option<OutputNeed> {
        // Keys first, so no map guard is held while each need is read.
        let minds: Vec<Uuid> = self.emitted.iter().map(|entry| *entry.key()).collect();
        let needs: Vec<OutputNeed> = minds.into_iter().filter_map(|mind| self.need_of(mind)).collect();
        let median = |mut values: Vec<u32>| -> Option<u32> {
            values.sort_unstable();
            values.get(values.len() / 2).copied()
        };
        Some(OutputNeed {
            reasoning: median(needs.iter().map(|n| n.reasoning).collect())?,
            answer: median(needs.iter().map(|n| n.answer).collect())?,
            turns: 0, // none of them hers
            reasoning_at_least: None,
            answer_at_least: None,
        })
    }
}
