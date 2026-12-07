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

use super::super::calibration::{CalibrationParams, Margin, Rising};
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
    /// The time each position past the chunk's start adds (`calibration::Rising`), in seconds a token squared.
    pub depth: f64,
    pub most: NonZeroU64,
    /// The calibrated ratio, when the calibration is warm; `None` while cold.
    pub calibrated: Option<f64>,
}

impl Situation {
    fn cost(&self) -> Rising<Duration> {
        Rising { fixed: self.fixed, per_unit: self.per_token, depth: self.depth }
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
        Situation { room: Duration::ZERO, fixed: Duration::ZERO, per_token: Duration::ZERO, depth: 0.0, most: NonZeroU64::MIN, calibrated: None }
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

/// The chunk decision's fixed layout (decide::packed): its situation is seven fixed numbers, its outcome three, so a
/// captured decision is 107 bytes, its outcome 40, with nothing walked or named per record. Version 2 adds her depth part.
impl super::super::packed::Packed for Chunk {
    const VERSION: u16 = 2;
    /// room, fixed, per token, depth, most, the calibrated ratio and whether there is one (8 bytes each)
    const SITUATION: usize = 7 * 8;
    /// room, took, moved
    const OUTCOME: usize = 3 * 8;
    const POLICIES: &'static [&'static str] = &["baseline", CALIBRATED];
    const CONDITIONS: &'static [&'static str] = &[];

    fn pack_situation(s: &Situation, out: &mut Vec<u8>) -> Result<(), super::super::packed::Unpackable> {
        use super::super::packed::{put_duration, put_f64, put_u64};
        put_duration(out, s.room)?;
        put_duration(out, s.fixed)?;
        put_duration(out, s.per_token)?;
        put_f64(out, s.depth);
        put_u64(out, s.most.get());
        put_f64(out, s.calibrated.unwrap_or(0.0)); // unwrap_or: the next field says whether there is one
        put_u64(out, u64::from(s.calibrated.is_some()));
        Ok(())
    }

    fn pack_action(action: Action) -> (u8, u64) {
        match action {
            Action::Predicted => (0, 0),
            Action::Calibrated => (1, 0),
        }
    }

    fn pack_outcome(o: &Outcome, out: &mut Vec<u8>) -> Result<(), super::super::packed::Unpackable> {
        use super::super::packed::{put_duration, put_u64};
        put_duration(out, o.room)?;
        put_duration(out, o.took)?;
        put_u64(out, o.moved);
        Ok(())
    }

    fn unpack_situation(b: &mut super::super::packed::Bytes<'_>) -> Result<Situation, super::super::packed::Unpackable> {
        let (room, fixed, per_token, depth) = (b.duration()?, b.duration()?, b.duration()?, b.f64()?);
        let most = NonZeroU64::new(b.u64()?).ok_or(super::super::packed::Unpackable::Malformed)?;
        let (ratio, present) = (b.f64()?, b.u64()?);
        Ok(Situation { room, fixed, per_token, depth, most, calibrated: (present == 1).then_some(ratio) })
    }

    fn unpack_action(tag: u8, _payload: u64) -> Result<Action, super::super::packed::Unpackable> {
        match tag {
            0 => Ok(Action::Predicted),
            1 => Ok(Action::Calibrated),
            _ => Err(super::super::packed::Unpackable::Malformed),
        }
    }

    fn unpack_outcome(b: &mut super::super::packed::Bytes<'_>) -> Result<Outcome, super::super::packed::Unpackable> {
        Ok(Outcome { room: b.duration()?, took: b.duration()?, moved: b.u64()? })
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

    // what this catches: a restart racing a decided contest again from its start, or serving a winner other than the
    // last one (Joel, 2026-12-03: "start near equilibrium at the last best known configuration"). A race undecided at
    // the stop resumes racing beside the same incumbent; a promoted winner serves from the first decision on; a state
    // naming another contestant is refused and leaves the race as built.
    #[test]
    fn the_race_resumes_its_last_winner() {
        let fresh = || algorithms().and_then(|registry| registry.create(RACE)).expect("test: the race exists"); // expect: the test's own precondition
        let built = fresh();
        let mut racing = Vec::new();
        built.save(&mut racing);
        let mut resumed = fresh();
        resumed.load(&racing).expect("test: its own state loads"); // expect: the test's own assertion
        let mut again = Vec::new();
        resumed.save(&mut again);
        assert_eq!(again, racing, "a race undecided at the stop resumes as it was: the same incumbent, still racing");
        // the calibrated sizing was promoted: its name serving, no challenger, its (empty) state
        let promoted = |winner: &str| {
            let mut state = vec![winner.len() as u8];
            state.extend_from_slice(winner.as_bytes());
            state.push(0);
            state.extend_from_slice(&0u64.to_le_bytes());
            state
        };
        let mut won = fresh();
        won.load(&promoted(CALIBRATED)).expect("test: a promoted state loads"); // expect: the test's own assertion
        assert_eq!(won.id().name, CALIBRATED, "the winner serves from the first decision");
        let mut kept = Vec::new();
        won.save(&mut kept);
        assert_eq!(kept, promoted(CALIBRATED), "and saves itself as the winner, racing no one");
        let mut foreign = fresh();
        assert!(foreign.load(&promoted("a policy no one declared")).is_err(), "another contestant's state is refused");
        let mut unchanged = Vec::new();
        foreign.save(&mut unchanged);
        assert_eq!(unchanged, racing, "and leaves the race as built");
    }

    fn situation(calibrated: Option<f64>) -> Situation {
        Situation { room: Duration::from_millis(1_000), fixed: Duration::from_millis(127), per_token: Duration::from_micros(437), depth: 0.0, most: NonZeroU64::MIN.saturating_add(4_095), calibrated }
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

    // what this catches (Joel, 2026-11-29: no costly encoding): a fixed layout that does not read back what it wrote,
    // that is not the size it declares (a reader would misalign every record after it), or that writes a chooser the
    // use case does not declare instead of refusing it.
    #[test]
    fn a_chunk_decision_packs_to_its_declared_layout_and_reads_back_as_it_was() {
        use super::super::super::capture::Run;
        use super::super::super::packed::{issue_bytes, pack_issue, pack_terminal, terminal_bytes, unpack_issue, unpack_terminal, Unpackable};
        use super::super::super::{Decided, Decider, PolicyId};
        let mut decider = Decider::new(Box::new(Calibrated), DECISIONS);
        let warm = situation(Some(1.6));
        let Decided::Act(id, action) = decider.decide(&warm, &[]) else { panic!("a warm chunk decides") };
        let record = decider.records().last().expect("test: the decision is recorded"); // expect: decided above
        let mut bytes = Vec::with_capacity(issue_bytes::<Chunk>());
        assert_eq!(pack_issue(Run(3), record, &mut bytes), Ok(()));
        assert_eq!(bytes.len(), issue_bytes::<Chunk>(), "exactly the declared layout");
        let back = unpack_issue::<Chunk>(&bytes).expect("test: it reads back"); // expect: packed above
        assert_eq!((back.run, back.id, back.situation, back.verdict, back.policy), (Run(3), id, warm, record.verdict, record.policy));
        assert_eq!(action, Action::Calibrated);
        let outcome = Outcome { room: Duration::from_millis(1_000), took: Duration::from_millis(612), moved: 1_139 };
        assert_eq!(pack_terminal::<Chunk>(Run(3), id, &outcome, &mut bytes), Ok(()));
        assert_eq!(bytes.len(), terminal_bytes::<Chunk>());
        assert_eq!(unpack_terminal::<Chunk>(&bytes), Ok((Run(3), id, outcome)));
        struct Stranger;
        impl Policy<Chunk> for Stranger {
            fn id(&self) -> PolicyId {
                PolicyId { name: "a policy no one declared", parameters: 0 }
            }
            fn choose(&mut self, _: &Situation, _: &[Action]) -> Choice {
                Choice { index: 0, expected: None }
            }
        }
        let mut strangers = Decider::new(Box::new(Stranger), DECISIONS);
        let Decided::Act(..) = strangers.decide(&warm, &[]) else { panic!("a warm chunk decides") };
        let stranger = strangers.records().last().expect("test: recorded"); // expect: decided above
        assert_eq!(pack_issue(Run(3), stranger, &mut bytes), Err(Unpackable::Policy("a policy no one declared")));
        assert_eq!(unpack_issue::<Chunk>(&bytes[..8]).map(|_| ()), Err(Unpackable::Malformed), "short bytes are refused, never misread");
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
