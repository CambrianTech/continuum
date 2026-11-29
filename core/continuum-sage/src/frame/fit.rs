//! Making each entry fit (ONE-FRAME-ONE-MEMORY.md, "Making each entry fit"; Joel, 2026-11-28: "the algorithm at
//! central command makes it happen and the concern knows what works and/or how to reduce to fit"). One `decide` use
//! case, so its algorithms live in the one registry every decision uses (OpenCV's `cv::Algorithm` reuse): created by
//! name, typed parameters, learned state saved and loaded, compared on replay.
//!
//! The concern declares, through its `Units` (one level) or `Leveled` (several) parent, an offer per level: the unit
//! the frame's time holds at that level, its time and scratch, and the level's measured loss. Central command adds
//! what the placer says at its capacity revision: the room free now, what it could free below this entry, and how
//! long those moves take. The envelope admits only what is feasible; the order it writes is the baseline's choice.
//! hot-path: decided per entry per frame; the situation's buffer is reused.

use std::num::NonZeroU64;
use std::time::Duration;

use continuum_contest::assign::Seed;
use continuum_contest::differentiator::{Sequential, Unsupported};

use crate::decide::{Algorithms, Baseline, Deferred, Featured, Gate, LinearUcb, Measured, Selection, Unknown, UseCase};
use crate::place::Bytes;

/// One way to run the entry: at a declared level, the unit the frame's time holds there.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Offer {
    /// The concern's level of detail: 0 is its finest.
    pub level: u8,
    pub unit: u64,
    /// The unit's time on the device and its scratch beside what stays resident.
    pub time: Duration,
    pub scratch: Bytes,
    /// What the level gives up, measured in the concern's own unit; 0 at its finest.
    pub loss: Measured<f64>,
}

/// One entry at a frame, as central command sees it.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation {
    /// The concern's offers, finest level first.
    pub offers: Vec<Offer>,
    /// The frame's time left for this entry, after the entries placed before it (the shared grant's time).
    pub time: Duration,
    /// Free on the device at `revision`, after the entries placed before it (the shared grant's bytes).
    pub room: Bytes,
    /// What the placer could free for this entry by moving holdings below its priority, and how long that takes.
    pub freeable: Bytes,
    pub moves: Measured<Duration>,
    /// Everything the host leaves us at `revision`: a floor above this, at every level, is `Infeasible`.
    pub ours: NonZeroU64,
    /// Her wait bound (the lane's, at her urgency): what every time is read against.
    pub bound: Duration,
    /// The capacity revision this was read at, recorded with the grant.
    pub revision: u64,
}

/// What a booking waits on (Codex, 2026-11-28 20:27Z): its bytes, from the placer's grant; or only time, the next
/// eligible frame, which a placer grant would never wake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Wake {
    Bytes,
    Time,
}

/// What central command does with the entry this frame. An offer is named by its index in `Situation::offers`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// It fits now: run this offer (its finest level that fits, or a coarser one).
    Run(u8),
    /// It fits once the placer moves holdings below it: prepare this offer's ask, run it when granted.
    AfterMoves(u8),
    /// It waits, booked on what it waits for.
    Book(Wake),
}

/// What the entry came to (Codex: the actual elapsed wait and the measured quality; the wait a choice saved is a
/// matched comparison's, not an outcome's).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub waited: Duration,
    /// How many times it was decided again before it ran (a booking repriced, moves that did not land in time, a
    /// capacity change under it): the first guess's mistakes, which the learner learns to make fewer of (Joel, 2026-11-28).
    pub redecided: u32,
    pub bound: Duration,
    pub loss: Measured<f64>,
}

#[derive(Debug, Clone, Copy)]
pub struct Fit;

impl UseCase for Fit {
    type Situation = Situation;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "fit";

    /// Feasible actions only, in the baseline's order: run now (finest first), then after moves (finest first),
    /// then a booking. An offer above everything the host leaves us is no option; only when every declared level is
    /// is the entry `Infeasible` (Codex: never for full precision alone).
    fn envelope(situation: &Situation, admissible: &mut Vec<Action>) -> Gate<Action> {
        let index = |at: usize| u8::try_from(at).ok();
        let ours = Bytes(situation.ours.get());
        let Some(least) = situation.offers.iter().map(|offer| offer.scratch.0).min() else {
            return Gate::Defer(Deferred { condition: "the concern declares no offer", have: 0.0, need: 0.0 });
        };
        let possible = situation.offers.iter().any(|offer| offer.scratch <= ours);
        if !possible {
            return Gate::Defer(Deferred { condition: "infeasible: every level's floor above what the host leaves us", have: situation.ours.get() as f64, need: least as f64 });
        }
        let fits_time = |offer: &Offer| offer.time <= situation.time;
        for (at, offer) in situation.offers.iter().enumerate() {
            if offer.scratch <= situation.room && fits_time(offer) {
                admissible.extend(index(at).map(Action::Run));
            }
        }
        let movable = Bytes(situation.room.0.saturating_add(situation.freeable.0));
        for (at, offer) in situation.offers.iter().enumerate() {
            if offer.scratch > situation.room && offer.scratch <= movable && fits_time(offer) {
                admissible.extend(index(at).map(Action::AfterMoves));
            }
        }
        // a level whose bytes fit but whose time does not waits for a frame; one whose bytes do not, for a grant
        let bytes_now = situation.offers.iter().any(|offer| offer.scratch <= movable);
        admissible.push(Action::Book(if bytes_now { Wake::Time } else { Wake::Bytes }));
        Gate::Choose
    }

    fn retain(slot: &mut Situation, from: &Situation) {
        slot.offers.clone_from(&from.offers);
        slot.time = from.time;
        slot.room = from.room;
        slot.freeable = from.freeable;
        slot.moves = from.moves;
        slot.ours = from.ours;
        slot.bound = from.bound;
        slot.revision = from.revision;
    }

    fn empty() -> Situation {
        Situation { offers: Vec::new(), time: Duration::ZERO, room: Bytes(0), freeable: Bytes(0), moves: Measured::Unmeasured, ours: NonZeroU64::MIN, bound: Duration::ZERO, revision: 0 } // cold: an empty slot is built once, at the decider's construction
    }
}

/// The learner's features of a candidate action (a booking's are the finest offer's, what it waits to run): bias; which kind it is (run, after moves, booked on time, booked on
/// bytes); the offer's loss, its time against the frame's, its scratch against what the host leaves us; the moves'
/// time against her bound; the device's pressure (room against ours).
pub const FEATURES: usize = 10;
/// The targets: minus the wait against her bound and the level's loss (maximized), and the re-decisions before it ran
/// (a load kept at or under one: first guesses mostly right).
pub const TARGETS: usize = 2;
/// The value target's unit, declared for the exploring learner: one whole wait bound (or one whole unit of a level's
/// loss), the size of a difference between two actions worth finding out.
pub const VALUE_UNIT: f64 = 1.0;
/// The load target's unit: one re-decision.
pub const LOAD_UNIT: f64 = 1.0;

fn against(time: Duration, scale: Duration) -> f64 {
    time.as_secs_f64() / scale.as_secs_f64().max(f64::MIN_POSITIVE)
}

fn share(part: Bytes, whole: NonZeroU64) -> f64 {
    part.0 as f64 / whole.get() as f64
}

/// The features of an action naming no offer the situation holds. The envelope never writes one; it is named so a
/// defect shows as itself in a trace, never priced as an offer that costs nothing.
const UNOFFERED: [f64; FEATURES] = [f64::NAN; FEATURES];

impl Featured<FEATURES, TARGETS> for Fit {
    /// A run or after-moves names its offer; a booking waits to run the finest one, so its features are that offer's.
    fn features(situation: &Situation, action: Action) -> [f64; FEATURES] {
        let at = match action {
            Action::Run(at) | Action::AfterMoves(at) => usize::from(at),
            Action::Book(_) => 0,
        };
        let Some(offer) = situation.offers.get(at) else { return UNOFFERED };
        let flag = |on: bool| f64::from(u8::from(on));
        let loss = offer.loss.value().unwrap_or(0.0); // unwrap_or: an unmeasured level has lost nothing yet seen
        let moves = situation.moves.value().unwrap_or(Duration::ZERO); // unwrap_or: moves not yet measured cost nothing yet seen
        [
            1.0,
            flag(matches!(action, Action::Run(_))),
            flag(matches!(action, Action::AfterMoves(_))),
            flag(action == Action::Book(Wake::Time)),
            flag(action == Action::Book(Wake::Bytes)),
            loss,
            against(offer.time, situation.time),
            share(offer.scratch, situation.ours),
            if matches!(action, Action::AfterMoves(_)) { against(moves, situation.bound) } else { 0.0 },
            share(situation.room, situation.ours),
        ]
    }

    fn measured(outcome: &Outcome) -> Option<[f64; TARGETS]> {
        let loss = outcome.loss.value()?;
        Some([-against(outcome.waited, outcome.bound) - loss, f64::from(outcome.redecided)])
    }
}

/// How many fit decisions a decider keeps for replay: one per entry per frame, so at a few entries a frame and a frame
/// every few tens of milliseconds, about a minute.
pub const DECISIONS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(4_096) {
    Some(decisions) => decisions,
    None => std::num::NonZeroUsize::MIN,
};

/// The exploring candidate: one wait bound and one re-decision its units.
fn exploring() -> LinearUcb<Fit, FEATURES, TARGETS> {
    LinearUcb::exploring(DECISIONS, [VALUE_UNIT, LOAD_UNIT])
}

/// Selection's rule for the fit: its first look at as many scored decisions each as there are features (the least that
/// determines a fit), its last at the replay ring's span, and a false-promotion budget of 5%: a declared contract, the
/// chance of promoting a challenger that is not better, which the floor's A/A gate measures it keeps.
const RULE: Result<Sequential, Unsupported> = Sequential::new(0.05, FEATURES as u64, DECISIONS.get() as u64);
const _: () = assert!(RULE.is_ok(), "the fit's selection rule is one the sequential differentiator can calibrate");

/// Selection's assignment seed: fixed, so a run's assignment reproduces.
const SEED: u64 = 0xF17;

/// The stock learner serving, the exploring candidate challenging, judged by `RULE`.
fn selection() -> Box<dyn crate::decide::Policy<Fit>> {
    let incumbent = Box::new(LinearUcb::<Fit, FEATURES, TARGETS>::new(DECISIONS)); // cold: built once, when the registry creates the policy
    match RULE {
        Ok(rule) => match Selection::<Fit, FEATURES, TARGETS>::new(incumbent, Box::new(exploring()), rule, Seed::new(SEED)) { // cold: built once, when the registry creates the policy
            Ok(selection) => Box::new(selection), // cold: built once, when the registry creates the policy
            // unreachable: the stock learner and the exploring candidate are registered under distinct names
            Err(alias) => {
                continuum_base::probe!(class = "sage.decide.selection.alias", name = alias.name, "two selection contestants share a name; the stock learner serves alone");
                Box::new(LinearUcb::<Fit, FEATURES, TARGETS>::new(DECISIONS)) // cold: built once
            }
        },
        Err(_) => incumbent, // unreachable: RULE is proven supported at compile time (the assertion above)
    }
}

/// The fit's algorithms by name: the baseline (the envelope's order: least wait, then the finest level), and the stock
/// linear UCB, the exploring candidate, and selection: the incumbent serving with the candidate competing beside it,
/// promoted only when it measures better.
pub fn algorithms() -> Result<Algorithms<Fit>, Unknown> {
    Algorithms::default()
        .register("baseline", || Box::new(Baseline))? // cold: the registry is built once, with its frame
        .register(crate::decide::LINEAR_UCB, || Box::new(LinearUcb::<Fit, FEATURES, TARGETS>::new(DECISIONS)))? // cold: built once
        .register(crate::decide::LINEAR_UCB_EXPLORING, || Box::new(exploring()))? // cold: built once
        .register(crate::decide::SELECTION, selection) // cold: built once
}
