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
//! The envelope's hard bounds are never relaxed: either policy chooses only among what the envelope offered.
//!
//! What it keeps across a restart (Joel, 2026-12-03: "start near equilibrium at the last best known configuration"):
//! which contestant serves, whether the challenger is still racing, and each live contestant's learned state. Its
//! owner saves at every verdict (`verdicts` changes) and at the stop, through the one saved-state store, whose write
//! is atomic: an interrupted save leaves the last committed winner. A trial undecided at the stop is not kept: its
//! settled outcomes are volatile, so it starts again beside the same winner, which a restart never demotes.

use std::marker::PhantomData;

use continuum_contest::assign::{Assigner, Seed};
use continuum_contest::differentiator::{Comparison, Differentiator, Sequential};
use continuum_contest::history::{Assigned, Attempted, History, Returned, Volatile};
use continuum_contest::measure::{Direction, Kind, Measure, Measures, Observed};
use continuum_contest::trial::{Attempt, ContestantId, Island, Regime, Trial, TrialId};

use super::linear_ucb::Featured;
use super::policy::{Choice, Policy, PolicyId, Refused};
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

/// Two contestants of one name: their outcomes would pool into one arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alias {
    pub name: &'static str,
}

/// The name it registers under.
pub const NAME: &str = "selection";

impl<U: Featured<D, M>, const D: usize, const M: usize> Selection<U, D, M> {
    /// `serving` holds the equilibrium; `challenger` competes beside it, judged by `rule`, its decisions
    /// assigned from `seed`. Two contestants of one name are refused: each arm is known by its name until a
    /// configuration carries its own immutable revision, so an alias would pool two arms' outcomes into one (Codex).
    pub fn new(serving: Box<dyn Policy<U>>, challenger: Box<dyn Policy<U>>, rule: Sequential, seed: Seed) -> Result<Self, Alias> {
        let ids = (ContestantId { name: serving.id().name, revision: 0 }, ContestantId { name: challenger.id().name, revision: 0 });
        if ids.0.name == ids.1.name {
            return Err(Alias { name: ids.0.name });
        }
        let mut assigner = Assigner::new(&[ids.0, ids.1], seed, TrialId { island: HERE, seq: 0 });
        let next = assigner.assign().map(|(_, who)| who);
        Ok(Self { serving, challenger: Some(challenger), ids, assigner, next, history: History::recover(Volatile::default()), rule, selected: Vec::new() })
    }

    /// What has been selected so far, in order.
    pub fn history(&self) -> &[Selected] {
        &self.selected
    }

    /// The name of the policy serving now.
    pub fn serving(&self) -> &'static str {
        self.serving.id().name
    }

    /// Who serves and who races, then each live one's learned state: what a restart resumes before its first decision.
    fn save_state(&self, into: &mut Vec<u8>) {
        name(into, self.serving.id().name);
        match &self.challenger {
            Some(challenger) => {
                into.push(1);
                name(into, challenger.id().name);
            }
            None => into.push(0),
        }
        part(into, |into| self.serving.save(into));
        if let Some(challenger) = &self.challenger {
            part(into, |into| challenger.save(into));
        }
    }

    /// What `save_state` wrote, against the two contestants this selection was built with: the saved winner serves
    /// (the challenger, when it was promoted), a retired challenger stays retired, a race undecided at the stop starts
    /// again. Refused whole (it unchanged) for other contestants or bytes it did not write.
    fn load_state(&mut self, from: &[u8]) -> Result<(), Refused> {
        let refused = Refused::State { algorithm: NAME, bytes: from.len() };
        let (serving, rest) = take_name(from).ok_or(refused)?;
        let (racing, rest) = match rest.split_first().ok_or(refused)? {
            (0, rest) => (None, rest),
            (1, rest) => take_name(rest).map(|(racing, rest)| (Some(racing), rest)).ok_or(refused)?,
            _ => return Err(refused),
        };
        let (serving_state, rest) = take_part(rest).ok_or(refused)?;
        let (racing_state, rest) = match racing {
            Some(_) => take_part(rest).map(|(state, rest)| (Some(state), rest)).ok_or(refused)?,
            None => (None, rest),
        };
        if !rest.is_empty() {
            return Err(refused);
        }
        let (built, challenger) = (self.ids.0.name.as_bytes(), self.ids.1.name.as_bytes());
        match (serving, racing) {
            // the race goes on beside the same winner
            (s, Some(r)) if s == built && r == challenger => {
                // whole or nothing: the incumbent's state as it was, put back if the challenger's is refused (a
                // policy's own saved bytes load back; a stateless one saves none and has nothing to put back)
                let mut prior = Vec::new(); // cold: once, at start
                self.serving.save(&mut prior);
                self.serving.load(serving_state)?;
                if let (Some(policy), Some(state)) = (&mut self.challenger, racing_state) {
                    if let Err(refused) = policy.load(state) {
                        if self.serving.load(&prior).is_err() {
                            continuum_base::probe!(class = "sage.decide.selection.unrestored", use_case = U::NAME, "the incumbent's prior state did not load back after its challenger's was refused");
                        }
                        return Err(refused);
                    }
                }
            }
            // the built incumbent won: the challenger stays retired
            (s, None) if s == built => {
                self.serving.load(serving_state)?;
                self.challenger = None;
            }
            // the challenger was promoted: it serves, the built incumbent retired
            (s, None) if s == challenger => {
                let Some(mut winner) = self.challenger.take() else { return Err(refused) };
                if let Err(refused) = winner.load(serving_state) {
                    self.challenger = Some(winner);
                    return Err(refused);
                }
                self.serving = winner;
                self.ids = (self.ids.1, self.ids.0);
            }
            _ => return Err(refused),
        }
        Ok(())
    }

    fn challengers_turn(&self) -> bool {
        self.challenger.is_some() && self.next == Some(self.ids.1)
    }

    /// The contestant a record names as its chooser, if it is one of this contest's.
    fn contestant(&self, record: &Record<U>) -> Option<ContestantId> {
        [self.ids.0, self.ids.1].into_iter().find(|id| id.name == record.policy.name)
    }

    /// A decision a contestant chose was issued: its trial is registered now, open, so a late or missing outcome is a
    /// gap the settled prefix stops at, never a decision the comparison does not see (Codex on 272b20102a).
    fn open_trial(&mut self, record: &Record<U>) {
        let (Verdict::Chosen { .. }, Some(contestant)) = (record.verdict, self.contestant(record)) else { return };
        let id = TrialId { island: HERE, seq: record.id.0 };
        let assigned = self.history.assign(Trial { id, contestant, situation: record.issued, regime: Regime(0), propensity: 1.0 });
        let attempted = self.history.attempt(Attempt { trial: id, seq: 0, node: HERE, hardware: Regime(0) });
        if (assigned, attempted) != (Assigned::Accepted, Attempted::Accepted) {
            continuum_base::probe!(class = "sage.decide.selection.unopened", use_case = U::NAME, decision = record.id.0, "an issued decision could not be opened as a trial");
        }
    }

    /// A trial's outcome arrived: it closes the trial the decision opened, measured or, when the use case could not
    /// measure it, unmeasured: terminal, never pending, its missingness compared by the floor (Codex, 2026-11-29).
    fn close_trial(&mut self, record: &Record<U>, observed: Observed<M>) {
        let attempt = Attempt { trial: TrialId { island: HERE, seq: record.id.0 }, seq: 0, node: HERE, hardware: Regime(0) };
        if !matches!(self.history.returned(attempt, observed), Returned::Accepted) {
            continuum_base::probe!(class = "sage.decide.selection.unclosed", use_case = U::NAME, decision = record.id.0, "a decision's outcome closed no open trial");
        }
    }

    /// The floor's differentiator on each policy's settled outcomes.
    fn judge(&mut self) {
        if self.challenger.is_none() {
            return;
        }
        let ours: Vec<Observed<M>> = self.history.settled(self.ids.0).collect();
        let theirs: Vec<Observed<M>> = self.history.settled(self.ids.1).collect();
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

    /// Both contestants keep what they learn from, whichever chose: each learns from every closed record.
    fn issued(&mut self, record: &Record<U>, situation: &U::Situation) {
        self.serving.issued(record, situation);
        if let Some(challenger) = &mut self.challenger {
            challenger.issued(record, situation);
        }
        self.open_trial(record);
    }

    /// Every closed record teaches both; a decision a policy chose closes its trial; then the floor judges.
    fn verdicts(&self) -> u64 {
        self.selected.len() as u64 // usize to u64: lossless on every target we build
    }

    fn save(&self, into: &mut Vec<u8>) {
        self.save_state(into);
    }

    /// Empty bytes leave it as built; anything else is its own state against its own contestants, or refused whole.
    fn load(&mut self, from: &[u8]) -> Result<(), Refused> {
        if from.is_empty() {
            return Ok(());
        }
        self.load_state(from)
    }

    fn learn(&mut self, record: &Record<U>) {
        self.serving.learn(record);
        if let Some(challenger) = &mut self.challenger {
            challenger.learn(record);
        }
        let (Verdict::Chosen { .. }, Some(outcome)) = (record.verdict, &record.outcome) else { return };
        let observed = match U::measured(outcome) {
            Some(measured) => Observed::Measured(ordered(&measured)),
            None => Observed::Unmeasured,
        };
        self.close_trial(record, observed);
        self.judge();
    }
}

/// A contestant's name: its length (one byte), then its bytes.
fn name(into: &mut Vec<u8>, name: &str) {
    let bytes = &name.as_bytes()[..name.len().min(u8::MAX as usize)];
    into.push(bytes.len() as u8); // at most u8::MAX: cut above
    into.extend_from_slice(bytes);
}

fn take_name(from: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = from.split_first()?;
    rest.split_at_checked(usize::from(*len))
}

/// One part: its length (u64, little-endian), then what `write` wrote.
fn part(into: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>)) {
    let at = into.len();
    into.extend_from_slice(&[0; 8]);
    write(into);
    let len = (into.len() - at - 8) as u64; // usize to u64: lossless on every target we build
    into[at..at + 8].copy_from_slice(&len.to_le_bytes());
}

fn take_part(from: &[u8]) -> Option<(&[u8], &[u8])> {
    let (len, rest) = from.split_first_chunk::<8>()?;
    rest.split_at_checked(usize::try_from(u64::from_le_bytes(*len)).ok()?)
}
