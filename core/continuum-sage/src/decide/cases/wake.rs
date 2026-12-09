//! When a mind takes her own time: a turn now, or a wait before she is asked again (MIND-PARTS §8, the Wake part).
//!
//! The rule this replaces woke her own time only when something reached her since her last turn (the perception
//! region's `Attention::News`), so a quiet world was a coma: the M5, 2026-12-09, four residents dreamed from 04:00Z to
//! 13:25Z with 149 claimable cards on their board and every claim of theirs lapsed (HER-LOOP-IS-HER-OWN rule 2: the
//! substrate never decides for her that nothing is new). Joel: "I told you they'd dream if you made them rigged up via
//! chats and other heuristics."
//!
//! A wait is a duty cycle of her own measured turn, never a wall-clock constant: `Wait(r)` asks her again after her last
//! turn's length times `2^r`, so at the longest wait she takes one turn's time in 65 of the Core while nothing moves.
//! The envelope keeps the order the baseline takes (news: now; quiet: the longest wait, the slow clip EVENT-MIND §1
//! names) and offers every wait beside it; the learned arm prices each by what the turn that ended the wait landed (her
//! work's echoes in the world: the board changes she made; never lines she said, which would pay a cascade of filler,
//! MIND-PARTS §8) a wall hour, so turns that land shorten her waits and
//! turns that land nothing leave her at the clip because exploration found nothing better, not because a rule says.

use std::num::NonZeroUsize;
use std::time::Duration;

use continuum_contest::assign::Seed;
use continuum_contest::differentiator::{Sequential, Unsupported};

use super::super::linear_ucb::{Featured, LinearUcb};
use super::super::policy::{Baseline, Policy};
use super::super::use_case::{Gate, UseCase};
use super::super::{Algorithms, Selection, Unknown};

/// The waits offered: her turn's length times 1, 2, 4 ... 64.
pub const RUNGS: u8 = 7;

/// What her senses know when they ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Situation {
    /// Something reached her since her last turn began.
    pub news: bool,
    /// Her held cards and the reviews of her work.
    pub open_work: u32,
    /// Since her last turn ended.
    pub since_turn: Duration,
    /// Her last turn's wall time; `None` before her first in this life.
    pub turn: Option<Duration>,
    /// What her last turn landed in the world.
    pub last_landed: u32,
}

/// A turn of her own now, or a wait of `2^rung` of her last turn before she is asked again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Now,
    Wait(u8),
}

impl Action {
    /// How long she waits before she is asked again; `None` for a turn now.
    pub fn wait(self, turn: Duration) -> Option<Duration> {
        match self {
            Action::Now => None,
            Action::Wait(rung) => Some(turn.saturating_mul(1u32 << rung.min(RUNGS - 1))),
        }
    }

    /// The share of the wall her turns take at this action: one for a turn now, `1 / (1 + 2^rung)` at a wait.
    pub fn duty(self) -> f64 {
        match self {
            Action::Now => 1.0,
            Action::Wait(rung) => 1.0 / (1.0 + f64::from(1u32 << rung.min(RUNGS - 1))),
        }
    }
}

/// The turn that ended the decision's wait: what it landed, and the wall from the decision to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub landed: u32,
    pub until_end: Duration,
}

/// Her own time as a use case.
#[derive(Debug, Clone, Copy)]
pub struct Wake;

impl UseCase for Wake {
    type Situation = Situation;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "wake";

    /// Before her first turn in this life there is no turn to scale a wait by: she turns now (her first turn
    /// measures it). Otherwise every action, the baseline's first: a turn now on news, the longest wait in quiet.
    fn envelope(situation: &Situation, admissible: &mut Vec<Action>) -> Gate<Action> {
        if situation.turn.is_none() {
            return Gate::Forced(Action::Now);
        }
        let waits = (0..RUNGS).rev().map(Action::Wait);
        if situation.news {
            admissible.push(Action::Now);
            admissible.extend(waits);
        } else {
            admissible.extend(waits);
            admissible.push(Action::Now);
        }
        Gate::Choose
    }

    fn retain(slot: &mut Situation, from: &Situation) {
        *slot = *from;
    }

    fn empty() -> Situation {
        Situation { news: false, open_work: 0, since_turn: Duration::ZERO, turn: None, last_landed: 0 }
    }
}

/// Her work open, and what her last turn landed, each read on a scale of eight and capped there.
fn eighths(count: u32) -> f64 {
    f64::from(count.min(8)) / 8.0
}

/// The action's duty alone and beside each fact it could matter with; one target: what landed a wall hour.
pub const FEATURES: usize = 5;
pub const TARGETS: usize = 1;

impl Featured<FEATURES, TARGETS> for Wake {
    fn features(situation: &Situation, action: Action) -> [f64; FEATURES] {
        let duty = action.duty();
        [1.0, duty, duty * f64::from(u8::from(situation.news)), duty * eighths(situation.open_work), duty * eighths(situation.last_landed)]
    }

    fn measured(outcome: &Outcome) -> Option<[f64; TARGETS]> {
        let hours = outcome.until_end.as_secs_f64() / 3_600.0;
        (hours > 0.0).then(|| [f64::from(outcome.landed) / hours])
    }
}

/// How many decisions are kept and remembered: about a day of a busy mind's turns.
pub const DECISIONS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1_023);

/// The learned arm's least optimism: one act an hour.
const UNIT: [f64; TARGETS] = [1.0];

/// The race's rule: a first look after 16 closed decisions, at a 5% false promotion budget.
const RULE: Result<Sequential, Unsupported> = Sequential::new(0.05, 16, DECISIONS.get() as u64);
const _: () = assert!(RULE.is_ok(), "the wake race's rule is one the sequential differentiator can calibrate");

/// The race's assignment seed: fixed, so a run's assignment reproduces.
const SEED: u64 = 0x3A4E;

/// The name the race registers under, serving every mind.
pub const RACE: &str = super::super::SELECTION;

fn learned() -> Box<dyn Policy<Wake>> {
    Box::new(LinearUcb::<Wake, FEATURES, TARGETS>::exploring(DECISIONS, UNIT))
}

/// The baseline (the envelope's first) serving, the learned arm challenging.
fn race() -> Box<dyn Policy<Wake>> {
    match RULE.map(|rule| Selection::<Wake, FEATURES, TARGETS>::new(Box::new(Baseline), learned(), rule, Seed::new(SEED))) {
        Ok(Ok(selection)) => Box::new(selection), // cold: built once per mind
        // unreachable: the rule is proven supported at compile time, and the two contestants have distinct names
        Ok(Err(_)) | Err(_) => Box::new(Baseline),
    }
}

/// Her own time's algorithms by name: the baseline, the learned arm, and the race between them.
pub fn algorithms() -> Result<Algorithms<Wake>, Unknown> {
    Algorithms::default()
        .register("baseline", || Box::new(Baseline))? // cold: built once per mind
        .register(super::super::LINEAR_UCB_EXPLORING, learned)? // cold: built once per mind
        .register(RACE, race) // cold: built once per mind
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::super::{Decided, Decider};

    fn quiet(turn: Option<Duration>) -> Situation {
        Situation { news: false, open_work: 3, since_turn: Duration::from_secs(60), turn, last_landed: 0 }
    }

    // what this catches (the M5, 2026-12-09 04:00-13:25Z): a quiet mind with open work never asked again. Every quiet
    // situation offers a wait, and the baseline takes the longest one: a slow clip, never `None` forever; news takes a
    // turn now; before her first turn there is nothing to scale a wait by, so she turns.
    #[test]
    fn a_quiet_mind_waits_a_bounded_multiple_of_her_turn_never_forever() {
        let turn = Duration::from_secs(40);
        let mut admissible = Vec::new();
        assert_eq!(Wake::envelope(&quiet(None), &mut admissible), Gate::Forced(Action::Now), "no turn yet: she turns");
        admissible.clear();
        assert_eq!(Wake::envelope(&quiet(Some(turn)), &mut admissible), Gate::Choose);
        assert_eq!(admissible.first(), Some(&Action::Wait(RUNGS - 1)), "quiet: the baseline's first is the longest wait");
        assert_eq!(admissible.len(), usize::from(RUNGS) + 1, "every wait and a turn now are offered");
        assert_eq!(Action::Wait(RUNGS - 1).wait(turn), Some(turn * 64), "the slow clip: 64 of her turns, never forever");
        let news = Situation { news: true, ..quiet(Some(turn)) };
        admissible.clear();
        assert_eq!(Wake::envelope(&news, &mut admissible), Gate::Choose);
        assert_eq!(admissible.first(), Some(&Action::Now), "news: the baseline turns now");
        let mut decider = Decider::<Wake>::new(Box::new(Baseline), DECISIONS);
        assert!(matches!(decider.decide(&quiet(Some(turn)), &[]), Decided::Act(_, Action::Wait(6))), "the baseline serves the clip");
    }

    // what this catches: a learned arm that cannot leave the clip when her turns land work (her waits must shorten), or
    // one that spins her at a full duty when they land nothing. Trained on a world where a turn lands two acts, it
    // turns now; on one where nothing lands, it never prefers a turn now over a wait.
    #[test]
    fn the_learned_arm_shortens_her_wait_when_her_turns_land_and_not_when_they_do_not() {
        let turn = Duration::from_secs(40);
        let situation = Situation { last_landed: 2, ..quiet(Some(turn)) };
        let train = |landed: u32| {
            let mut decider = Decider::<Wake>::new(learned(), DECISIONS);
            for round in 0..400u32 {
                let Decided::Act(id, action) = decider.decide(&situation, &[]) else { panic!("test: a quiet mind decides") };
                let waited = action.wait(turn).unwrap_or(Duration::ZERO);
                // the world: a turn lands `landed` acts whenever it runs; its wall varies a little, as a real turn's does
                let _closed = decider.outcome(id, Outcome { landed, until_end: waited + turn + Duration::from_secs(u64::from(round % 3)) });
            }
            match decider.decide(&situation, &[]) {
                Decided::Act(_, action) => action,
                other => panic!("test: a trained arm decides, got {other:?}"),
            }
        };
        assert_eq!(train(2), Action::Now, "turns that land: she keeps working");
        assert_ne!(train(0), Action::Now, "turns that land nothing: she is not run at a full duty for nothing");
    }

    // what this catches: the race registered under a name her senses cannot create.
    #[test]
    fn the_race_is_created_by_name() {
        let race = algorithms().and_then(|registry| registry.create(RACE)).expect("test: the race is registered"); // expect: registered above
        assert_eq!(race.id().name, "baseline", "the baseline serves until the learned arm measures better");
    }
}
