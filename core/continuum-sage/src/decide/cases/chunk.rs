//! How large a prefill chunk the lane steps, as its own decision raced under selection (docs/architecture/SELECTION.md;
//! Joel, 2026-11-29: "build it more formally"; Codex, 2026-11-29: the quantile reserve as a candidate under the existing
//! selection owner).
//!
//! The lane chooses which mind steps; this chooses how her prefill chunk is priced. The chunk is her cost model
//! ([`Linear`]: her fixed part plus her time a token) fitted to the room the other waiters leave her, at a margin:
//! - [`Action::Predicted`] sizes to the prediction (no margin): the lane's sizing before calibration, the incumbent;
//! - [`Action::Calibrated`] sizes at the lane's calibrated margin ([`Calibration`]: the 95th percentile of its recent
//!   steps' actual over predicted time), the challenger. Offered only once the calibration is warm: before that there
//!   is nothing to race, and the incumbent's sizing is forced.
//!
//! Selection assigns each chunk to one of them by its seeded, balanced draw, so both arms are measured on the same live
//! load, step by step. An outcome's load is the step's time against the room it was sized for (kept at or under one:
//! a chunk that overruns carries a waiter past her bound); its value is the tokens it moved a second of engine time (Joel,
//! 2026-11-29: optimize for throughput while avoiding overflow): every chunk pays her fixed part again, so a margin that
//! slices too finely loses throughput, and one that overruns breaks the load. The challenger is promoted only when it
//! measures better.
//!
//! The M5, 2026-11-29 (`continuum-capture` `lane_decisions --model`, 4,597 recorded prefill steps held out in time
//! order): sized to the prediction, 54.9% of chunks finished inside the time they were sized for; at the calibrated
//! margin (256 steps, used from 64) 94.5% did, at 68% of the room.

use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

use continuum_contest::assign::Seed;
use continuum_contest::differentiator::{Sequential, Unsupported};

use super::super::calibration::{CalibrationParams, Linear, Margin};
use super::super::linear_ucb::Featured;
use super::super::measured::Fraction;
use super::super::policy::{Baseline, Choice, Policy, PolicyId};
use super::super::use_case::{Gate, UseCase, Violation};
use super::super::{Algorithms, Selection, Unknown};

/// How the lane's chunk calibration is kept: the 95th percentile of the last 256 steps' actual over predicted time, used
/// from 64. Measured, not chosen (above): from 16 to 256 steps held out, coverage 88.2 to 94.5%; 256 used from 64
/// matched the longest windows.
pub const CALIBRATION: CalibrationParams = CalibrationParams {
    retains: NonZeroUsize::MIN.saturating_add(255),
    warm_from: NonZeroUsize::MIN.saturating_add(63),
    coverage: Fraction::P95,
};

/// A chunk to size: the room the other waiters leave her, her cost model, the most one step may move, and the lane's
/// calibrated margin now.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation {
    pub room: Duration,
    pub fixed: Duration,
    pub per_token: Duration,
    pub most: NonZeroU64,
    /// The calibrated ratio, when the calibration is warm; `None` while cold.
    pub calibrated: Option<f64>,
}

impl Situation {
    fn cost(&self) -> Linear<Duration> {
        Linear { fixed: self.fixed, per_unit: self.per_token }
    }

    /// The margin `action` sizes at.
    pub fn margin(&self, action: Action) -> Margin {
        match (action, self.calibrated) {
            (Action::Calibrated, Some(ratio)) => Margin::Warm { ratio, samples: CALIBRATION.retains.get() },
            (Action::Predicted, _) | (Action::Calibrated, None) => Margin::None,
        }
    }

    /// The tokens `action` sizes her chunk to: the most whose cost at its margin stays inside the room, and one when
    /// not one fits (a step always advances her: the lane's minimum quantum).
    pub fn tokens(&self, action: Action) -> u64 {
        use super::super::calibration::Fits;
        match self.cost().within(self.room, self.margin(action).factor(), self.most) {
            Fits::Whole(tokens) | Fits::Part(tokens) => tokens.get(),
            Fits::None => 1,
        }
    }
}

/// The margin a chunk is sized at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    Predicted,
    Calibrated,
}

/// What the step took against the room it was sized for.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub room: Duration,
    /// The step's engine time, less any switch.
    pub took: Duration,
    pub moved: u64,
}

/// The chunk sizing as a use case.
#[derive(Debug, Clone, Copy)]
pub struct Chunk;

impl UseCase for Chunk {
    type Situation = Situation;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "chunk";

    /// The incumbent's sizing first; the calibrated one beside it only once the calibration is warm.
    fn envelope(situation: &Situation, admissible: &mut Vec<Action>) -> Gate<Action> {
        if situation.calibrated.is_none() {
            return Gate::Forced(Action::Predicted);
        }
        admissible.extend([Action::Predicted, Action::Calibrated]);
        Gate::Choose
    }

    /// A step past the room it was sized for carries a waiter past her bound.
    fn constraint(outcome: &Outcome) -> Option<Violation> {
        (outcome.took > outcome.room).then(|| Violation { constraint: "a chunk's step within the room it was sized for (s)", measured: outcome.took.as_secs_f64(), limit: outcome.room.as_secs_f64() })
    }

    fn retain(slot: &mut Situation, from: &Situation) {
        *slot = *from;
    }

    fn empty() -> Situation {
        Situation { room: Duration::ZERO, fixed: Duration::ZERO, per_token: Duration::ZERO, most: NonZeroU64::MIN, calibrated: None }
    }
}

/// One feature (the margin the action sizes at) and two targets: tokens moved a second of engine time (value), and its
/// time against the room (a load kept at or under one).
pub const FEATURES: usize = 1;
pub const TARGETS: usize = 2;

impl Featured<FEATURES, TARGETS> for Chunk {
    fn features(situation: &Situation, action: Action) -> [f64; FEATURES] {
        [situation.margin(action).factor()]
    }

    fn measured(outcome: &Outcome) -> Option<[f64; TARGETS]> {
        let (room, took) = (outcome.room.as_secs_f64(), outcome.took.as_secs_f64());
        if !(room > 0.0 && took > 0.0) {
            return None;
        }
        Some([outcome.moved as f64 / took, took / room])
    }
}

/// The calibrated sizing: whenever it is offered.
#[derive(Debug, Clone, Copy, Default)]
pub struct Calibrated;

/// Its name, as records and selection know it.
pub const CALIBRATED: &str = "calibrated";

impl Policy<Chunk> for Calibrated {
    fn id(&self) -> PolicyId {
        PolicyId { name: CALIBRATED, parameters: 0 }
    }

    fn choose(&mut self, _: &Situation, admissible: &[Action]) -> Choice {
        Choice { index: admissible.iter().position(|action| *action == Action::Calibrated).unwrap_or(0), expected: None } // unwrap_or: offered only with Calibrated; else the envelope's first
    }
}

/// How many chunk decisions are kept, and the longest the race compares: one per prefill step.
pub const DECISIONS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(4_095);

/// The race's rule: its first look after the calibration's own warm-up (a p95 needs that many steps), at a 5% false
/// promotion budget.
const RULE: Result<Sequential, Unsupported> = Sequential::new(0.05, CALIBRATION.warm_from.get() as u64, DECISIONS.get() as u64);
const _: () = assert!(RULE.is_ok(), "the chunk race's rule is one the sequential differentiator can calibrate");

/// The race's assignment seed: fixed, so a run's assignment reproduces.
const SEED: u64 = 0xC4A;

/// The name selection registers under, serving the race.
pub const RACE: &str = super::super::SELECTION;

/// The incumbent (sized to the prediction) serving, the calibrated sizing challenging.
fn race() -> Box<dyn Policy<Chunk>> {
    match RULE.map(|rule| Selection::<Chunk, FEATURES, TARGETS>::new(Box::new(Baseline), Box::new(Calibrated), rule, Seed::new(SEED))) {
        Ok(Ok(selection)) => Box::new(selection), // cold: built once, when the registry creates the policy
        // unreachable: the rule is proven supported at compile time, and the two contestants have distinct names
        Ok(Err(_)) | Err(_) => Box::new(Baseline),
    }
}

/// The chunk sizing's algorithms by name: the baseline (sized to the prediction), the calibrated sizing, and the race.
pub fn algorithms() -> Result<Algorithms<Chunk>, Unknown> {
    Algorithms::default()
        .register("baseline", || Box::new(Baseline))? // cold: the registry is built once, with the lane
        .register(CALIBRATED, || Box::new(Calibrated))? // cold: built once
        .register(RACE, race) // cold: built once
}

#[cfg(test)]
mod tests {
    use super::*;

    fn situation(calibrated: Option<f64>) -> Situation {
        Situation { room: Duration::from_millis(1_000), fixed: Duration::from_millis(127), per_token: Duration::from_micros(437), most: NonZeroU64::MIN.saturating_add(4_095), calibrated }
    }

    // what this catches: a race offered before the calibration can say anything (the challenger would size at a margin
    // of one, identical to the incumbent, and the comparison would measure nothing); a calibrated arm that does not
    // reserve its margin, or that reserves it on the per-token part only.
    #[test]
    fn the_calibrated_arm_is_raced_only_when_warm_and_sizes_the_whole_step_at_its_margin() {
        let mut admissible = Vec::new();
        assert_eq!(Chunk::envelope(&situation(None), &mut admissible), Gate::Forced(Action::Predicted), "cold: nothing to race");
        assert_eq!(Chunk::envelope(&situation(Some(1.6)), &mut admissible), Gate::Choose);
        assert_eq!(admissible, vec![Action::Predicted, Action::Calibrated], "the incumbent first");
        let warm = situation(Some(1.6));
        assert_eq!(warm.tokens(Action::Predicted), 1_997, "the M5's decision 0/10, sized to the prediction");
        assert_eq!(warm.tokens(Action::Calibrated), 1_139, "(1,000 / 1.6 - 127) / 0.437");
        let overrun = Outcome { room: Duration::from_millis(1_000), took: Duration::from_millis(1_108), moved: 1_995 };
        assert!(Chunk::constraint(&overrun).is_some(), "the M5's overrun is a violation of the room");
        let measured = Chunk::measured(&overrun).expect("test: a measured step"); // expect: room and time are positive
        assert!((measured[0] - 1_995.0 / 1.108).abs() < 1e-6, "value: tokens a second of engine time");
        assert!((measured[1] - 1.108).abs() < 1e-9, "load: its time against its room");
    }

    // what this catches: the race registered under a name the driver cannot create, or a race that does not run the
    // incumbent and the challenger side by side.
    #[test]
    fn the_race_is_created_by_name_and_serves_both_arms() {
        let mut race = algorithms().and_then(|a| a.create(RACE)).expect("test: the race is registered"); // expect: registered above
        let warm = situation(Some(1.6));
        let mut names = std::collections::BTreeSet::new();
        for _ in 0..64 {
            names.insert(race.id().name);
            let _choice = race.choose(&warm, &[Action::Predicted, Action::Calibrated]);
        }
        assert_eq!(names.into_iter().collect::<Vec<_>>(), vec!["baseline", CALIBRATED], "both arms choose, by the seeded draw");
    }
}
