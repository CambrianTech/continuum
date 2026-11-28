//! The chunk race run offline over a node's recorded lane steps (Joel, 2026-11-29: "iterate faster so you can make sure
//! the algorithm works"): the dyno for the chunk sizing, seconds where a live trial costs a restart and a window.
//!
//! Every recorded prefill step holds what the lane knew when it sized the chunk (the room, her fixed part and time a
//! token) and what the step took against what that model predicted. The error scales with the chunk (the depth table
//! shows no trend; the ratio is multiplicative), so a chunk of `n` tokens at that step is estimated to take
//! `ratio x cost(n)`. The simulation runs the live code itself (`Decider<Chunk>`, the policy registry, `Calibration`,
//! `Situation::tokens`) through those steps in their recorded order, so what it tunes is what ships. Its durations for
//! chunk sizes the lane did not run are ESTIMATED (Codex): a candidate it favours is confirmed live before promotion.

use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::{at_cutoff, Standing};
use continuum_sage::decide::cases::chunk;
use continuum_sage::decide::cases::lane::{self, Action, Outcome, Situation};
use continuum_sage::decide::{Calibration, CalibrationParams, Decided, Decider, Linear, Margin, Measured};

use continuum_capture::decision_frames::RecordedWindow;

type Window = RecordedWindow<Situation<PersonaId>, Action, Outcome>;

/// One recorded prefill step, as the simulation replays it.
#[derive(Debug, Clone, Copy)]
pub struct Step {
    room: Duration,
    cost: continuum_sage::decide::Rising<Duration>,
    /// What the step took against what its cost model predicted for the tokens it moved.
    ratio: f64,
}

/// Every recorded prefill step a chunk was sized for (one mind stepped, others waiting, her costs measured), in order.
pub fn steps(windows: &[&Window]) -> (Vec<Step>, u64) {
    let (mut out, mut most) = (Vec::new(), 1u64);
    for window in windows {
        for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
            let Standing::Terminal(issue, outcome) = standing else { continue };
            let Some(mind) = super::stepped(issue) else { continue };
            let (Some(cost), Some(room), Measured::Value(moved)) = (lane::chunk_cost(mind), lane::room(&issue.situation, Some(&mind.mind)), outcome.tokens) else { continue };
            let predicted = cost.cost(moved);
            let took = outcome.engine.saturating_sub(outcome.switching).as_secs_f64();
            if moved == 0 || !(predicted > 0.0) {
                continue;
            }
            most = most.max(moved);
            out.push(Step { room, cost, ratio: took / predicted });
        }
    }
    (out, most)
}

/// What one arm did in one period.
#[derive(Debug, Clone, Copy, Default)]
struct Tally {
    chunks: u64,
    overran: u64,
    tokens: u64,
    engine: f64,
}

/// Run `algorithm` (by its registered name) over `steps` with the calibration kept as `params`: each arm's chunks,
/// overruns of their room and tokens a second of engine time, by period (cold, then serving), and who serves at the end.
pub fn run(steps: &[Step], most: u64, algorithm: &'static str, params: CalibrationParams) -> Result<(), Box<dyn std::error::Error>> {
    let most = std::num::NonZeroU64::new(most).ok_or(Refused::NoSteps)?;
    let mut decider = Decider::new(chunk::algorithms()?.create(algorithm)?, chunk::DECISIONS);
    let mut calibration = Calibration::new(params);
    let mut tallies: std::collections::BTreeMap<(&'static str, &'static str), Tally> = std::collections::BTreeMap::new();
    for step in steps {
        let calibrated = match calibration.margin() {
            Margin::Warm { ratio, .. } => Some(ratio),
            Margin::Cold { .. } | Margin::None => None,
        };
        let situation = chunk::Situation { room: step.room, fixed: step.cost.fixed, per_token: step.cost.per_unit, depth: step.cost.depth, most, calibrated };
        let arm = decider.policy().name;
        let Decided::Act(id, action) = decider.decide(&situation, &[]) else { continue };
        let tokens = situation.tokens(action);
        let predicted = step.cost.cost(tokens);
        let took = Duration::from_secs_f64(step.ratio * predicted); // ESTIMATED for a size the lane did not run
        let _closed = decider.outcome(id, chunk::Outcome { room: step.room, took, moved: tokens });
        let _taught = calibration.observe(predicted, took.as_secs_f64());
        let period = if calibrated.is_none() { "cold" } else { "warm" };
        let tally = tallies.entry((period, arm)).or_default();
        tally.chunks += 1;
        tally.overran += u64::from(took > step.room);
        tally.tokens += tokens;
        tally.engine += took.as_secs_f64();
    }
    println!("{algorithm} (calibration: last {}, from {}, coverage {:.2}) over {} recorded steps; serving at the end: {}", params.retains, params.warm_from, params.coverage.get(), steps.len(), decider.policy().name);
    for ((period, arm), t) in tallies {
        println!("  {period:>5} {arm:>10}: {:>6} chunks, {:>5.1}% overran their room, {:>5.0} tokens per engine-second (estimated)", t.chunks, 100.0 * t.overran as f64 / t.chunks as f64, t.tokens as f64 / t.engine);
    }
    Ok(())
}

/// Why a simulation could not run.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
pub enum Refused {
    #[error("no recorded step moved a token: nothing to replay")]
    NoSteps,
    #[error("{0} is not a fraction in [0, 1]")]
    NotAFraction(f64),
    #[error("a calibration holds and warms from at least one step")]
    NoSamples,
}
