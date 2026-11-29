//! Selection: the fittest survives (docs/architecture/SELECTION.md; Joel, 2026-11-28: "the stock learner can keep the
//! equilibrium while the complex ml finds better solutions. It's a bit like an evolutionary algorithm"). A policy over
//! policies, so the decider and every use case are unchanged, built on the selection floor (`continuum-contest`):
//! - who chooses each decision is the floor's seeded, balanced assignment (never a fixed alternation);
//! - every closed record teaches both; a decision a policy chose is a trial in the floor's history, keyed by the
//!   decider's own decision id, its measurements the use case's (`Featured::measured`): its loads declared as bounds
//!   (kept at or under one) and ordered first, its value as the objective;
//! - the verdict is the floor's differentiator (`Sequential`: looks fixed in advance, its false-promotion budget spent
//!   per look) on each policy's settled outcomes: a better challenger is promoted and the incumbent retired; a worse
//!   one, or one alike at the last look, is retired.
//!
//! The envelope's hard bounds are never relaxed: either policy chooses only among what the envelope offered. Its history
//! is volatile (the decider's records are the durable side today); persisted selector state is the open item.

use std::marker::PhantomData;

use continuum_contest::assign::{Assigner, Seed};
use continuum_contest::differentiator::{Comparison, Differentiator, Sequential};
use continuum_contest::history::{Assigned, Attempted, History, Returned, Volatile};
use continuum_contest::measure::{Direction, Kind, Measure, Measures};
use continuum_contest::trial::{Attempt, ContestantId, Island, Regime, Trial, TrialId};

use super::linear_ucb::Featured;
use super::policy::{Choice, Policy, PolicyId};
use super::record::{Record, Verdict};
use super::use_case::UseCase;

/// What selection decided, in order: a trace of the population's history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Selected {
    /// The challenger was better and serves now; the incumbent is retired.
    Promoted { winner: &'static str, retired: &'static str },
    /// The challenger was worse, or alike at the last look, and is retired.
    Retired { challenger: &'static str, serving: &'static str, worse: bool },
}

/// A use case's measurements as the floor declares them: its loads (targets 1.. of `Featured::measured`) as bounds at
/// one, first; its value (target 0) as the objective, last.
struct Scored<U, const D: usize, const M: usize>(PhantomData<fn() -> U>);

impl<U, const D: usize, const M: usize> Clone for Scored<U, D, M> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<U, const D: usize, const M: usize> Copy for Scored<U, D, M> {}

impl<U: Featured<D, M>, const D: usize, const M: usize> Measures<M> for Scored<U, D, M> {
    const DECLARED: [Measure; M] = {
        let mut declared = [Measure { name: "load", unit: "its bound", kind: Kind::Bound { limit: 1.0 } }; M];
        if M > 0 {
            declared[M - 1] = Measure { name: "value", unit: "the use case's", kind: Kind::Objective { direction: Direction::Higher } };
        }
        declared
    };
    fn values(&self) -> [f64; M] {
        [0.0; M] // never read: the history holds the ordered values themselves (`ordered`)
    }
}

/// `Featured::measured`'s targets in the declared order: loads first, value last.
fn ordered<const M: usize>(measured: &[f64; M]) -> [f64; M] {
    let mut values = [0.0; M];
    for (at, value) in values.iter_mut().enumerate() {
        *value = if at + 1 < M { measured[at + 1] } else { measured[0] };
    }
    values
}

/// The island selection's trials are numbered on: they are this decider's, never migrated.
const HERE: Island = Island(0);

/// The incumbent serving, a challenger beside it, their trials, and what was selected.
pub struct Selection<U: UseCase, const D: usize, const M: usize> {
    serving: Box<dyn Policy<U>>,
    challenger: Option<Box<dyn Policy<U>>>,
    ids: (ContestantId, ContestantId),
    assigner: Assigner,
    /// Who chooses the next decision, drawn before the decider asks (it reads `id` first).
    next: Option<ContestantId>,
    history: History<Volatile<M>, M>,
    rule: Sequential,
    selected: Vec<Selected>,
}

/// The name it registers under.
pub const NAME: &str = "selection";

impl<U: Featured<D, M>, const D: usize, const M: usize> Selection<U, D, M> {
    /// `serving` holds the equilibrium; `challenger` (its own name) competes beside it, judged by `rule`, its decisions
    /// assigned from `seed`.
    pub fn new(serving: Box<dyn Policy<U>>, challenger: Box<dyn Policy<U>>, rule: Sequential, seed: Seed) -> Self {
        let ids = (ContestantId { name: serving.id().name, revision: 0 }, ContestantId { name: challenger.id().name, revision: 0 });
        let mut assigner = Assigner::new(&[ids.0, ids.1], seed, TrialId { island: HERE, seq: 0 });
        let next = assigner.assign().map(|(_, who)| who);
        Self { serving, challenger: Some(challenger), ids, assigner, next, history: History::recover(Volatile::default()), rule, selected: Vec::new() }
    }

    /// What has been selected so far, in order.
    pub fn history(&self) -> &[Selected] {
        &self.selected
    }

    /// The name of the policy serving now.
    pub fn serving(&self) -> &'static str {
        self.serving.id().name
    }

    fn challengers_turn(&self) -> bool {
        self.challenger.is_some() && self.next == Some(self.ids.1)
    }

    /// The decision `record` closed, as a trial of the policy that chose it.
    fn record_trial(&mut self, record: &Record<U>, measured: &[f64; M]) {
        let contestant = if record.policy.name == self.ids.0.name {
            self.ids.0
        } else if record.policy.name == self.ids.1.name {
            self.ids.1
        } else {
            return; // chosen by a policy no longer in this contest
        };
        let id = TrialId { island: HERE, seq: record.id.0 };
        let attempt = Attempt { trial: id, seq: 0, node: HERE, hardware: Regime(0) };
        let assigned = self.history.assign(Trial { id, contestant, situation: record.issued, regime: Regime(0), propensity: 1.0 });
        let attempted = self.history.attempt(attempt);
        let returned = self.history.returned(attempt, ordered(measured));
        if (assigned, attempted, matches!(returned, Returned::Accepted)) != (Assigned::Accepted, Attempted::Accepted, true) {
            continuum_base::probe!(class = "sage.decide.selection.unrecorded", use_case = U::NAME, decision = record.id.0, "a decision's outcome could not be recorded as a trial");
        }
    }

    /// The floor's differentiator on each policy's settled outcomes.
    fn judge(&mut self) {
        if self.challenger.is_none() {
            return;
        }
        let ours: Vec<[f64; M]> = self.history.settled(self.ids.0).collect();
        let theirs: Vec<[f64; M]> = self.history.settled(self.ids.1).collect();
        let verdict = <Sequential as Differentiator<Scored<U, D, M>, M>>::compare(&self.rule, &ours, &theirs);
        let (challenger, serving) = (self.ids.1.name, self.ids.0.name);
        let selected = match verdict {
            Comparison::Better => {
                if let Some(winner) = self.challenger.take() {
                    self.serving = winner;
                }
                Selected::Promoted { winner: challenger, retired: serving }
            }
            Comparison::Worse => {
                self.challenger = None;
                Selected::Retired { challenger, serving, worse: true }
            }
            Comparison::Alike => {
                self.challenger = None;
                Selected::Retired { challenger, serving, worse: false }
            }
            Comparison::Undecided(_) => return,
        };
        self.selected.push(selected);
        continuum_base::probe!(class = "sage.decide.selected", use_case = U::NAME, selected = ?selected, "selection decided between the incumbent and its challenger");
    }
}

impl<U: Featured<D, M>, const D: usize, const M: usize> Policy<U> for Selection<U, D, M> {
    /// Whoever chooses next: the decider reads it before it asks, so each record names its chooser.
    fn id(&self) -> PolicyId {
        match (&self.challenger, self.challengers_turn()) {
            (Some(challenger), true) => challenger.id(),
            _ => self.serving.id(),
        }
    }

    fn choose(&mut self, situation: &U::Situation, admissible: &[U::Action]) -> Choice {
        let choice = match (&mut self.challenger, self.next == Some(self.ids.1)) {
            (Some(challenger), true) => challenger.choose(situation, admissible),
            _ => self.serving.choose(situation, admissible),
        };
        self.next = self.assigner.assign().map(|(_, who)| who);
        choice
    }

    /// Every closed record teaches both; a decision a policy chose is its trial; then the floor judges.
    fn learn(&mut self, record: &Record<U>) {
        self.serving.learn(record);
        if let Some(challenger) = &mut self.challenger {
            challenger.learn(record);
        }
        let (Verdict::Chosen { .. }, Some(outcome)) = (record.verdict, &record.outcome) else { return };
        let Some(measured) = U::measured(outcome) else { return };
        self.record_trial(record, &measured);
        self.judge();
    }
}
