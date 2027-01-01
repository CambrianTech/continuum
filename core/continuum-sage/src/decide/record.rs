//! The decision's record, the decider that writes it, and the replay that compares policies on it.
//! hot-path: the lane decides at every Core step (THE-LANE-ON-SAGE.md, "The types").
//!
//! The decider allocates once: a ring of record slots, found by `id % capacity`, and one buffer of
//! admissible actions, both reused at every decision. One counter stamps every decision and every
//! outcome, so replay can hand another policy the same sequence of choices and learned outcomes the
//! live policy saw, in the order it saw them.

use std::num::NonZeroUsize;

use continuum_flow::dataflow::InputRevision;

use super::policy::{Policy, PolicyId};
use super::use_case::{Deferred, Gate, UseCase, Violation};

/// One decision, in the order a decider made it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DecisionId(pub u64);

/// What the decider answered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Decided<A> {
    /// Carry this out and report its outcome under this id.
    Act(DecisionId, A),
    /// Nothing may be done now; ask again when the observations change.
    Defer(DecisionId, Deferred),
    /// Every record slot holds an open decision: nothing is decided until `open`'s outcome arrives.
    Full { open: DecisionId },
}

/// What was decided, by which policy, and what followed. It names the owner-published revisions the decision read;
/// the situation is borrowed from its owner at issue and never copied here (a policy or a sink that needs part of it
/// takes that part at `issued`).
#[derive(Debug)]
pub struct Record<U: UseCase> {
    pub id: DecisionId,
    /// The counter's value when it was decided, and when its outcome arrived.
    pub issued: u64,
    pub closed: Option<u64>,
    pub read: Vec<InputRevision>,
    pub policy: PolicyId,
    pub verdict: Verdict<U::Action>,
    pub outcome: Option<U::Outcome>,
    pub violation: Option<Violation>,
}

/// What a decision came to: exactly the states that exist.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub enum Verdict<A> {
    /// A ring slot no decision has used yet.
    Vacant,
    /// The envelope forced it; the policy was not asked.
    Forced(A),
    /// The policy chose it, with the value it expected when it has a model of value.
    Chosen { action: A, expected: Option<f64> },
    /// The policy answered an index past the admissible actions; the envelope's first was taken.
    Refused { action: A, index: usize },
    /// Nothing could be done; asked again on fresh observations.
    Deferred(Deferred),
}

impl<A: Copy> Verdict<A> {
    /// The action taken, when one was.
    pub fn action(&self) -> Option<A> {
        match *self {
            Self::Forced(action) | Self::Chosen { action, .. } | Self::Refused { action, .. } => Some(action),
            Self::Vacant | Self::Deferred(_) => None,
        }
    }
}

impl<U: UseCase> Record<U> {
    fn vacant() -> Self {
        Self { id: DecisionId(0), issued: 0, closed: None, read: Vec::new(), policy: PolicyId { name: "", parameters: 0 }, verdict: Verdict::Vacant, outcome: None, violation: None } // cold: a ring slot is built once, at the decider's construction
    }

    /// The action taken, when one was.
    pub fn action(&self) -> Option<U::Action> {
        self.verdict.action()
    }
}

/// One constraint's broken outcomes so far: how many, and the one furthest past its limit.
#[derive(Clone, Copy)]
struct Broken {
    times: u64,
    worst: Violation,
}

impl Broken {
    /// `so_far` with one more; another constraint starts its own count.
    fn with(so_far: Option<Self>, violation: Violation) -> Self {
        let past = |v: &Violation| (v.measured - v.limit).abs();
        match so_far {
            Some(Self { times, worst }) if worst.constraint == violation.constraint => {
                Self { times: times + 1, worst: if past(&violation) > past(&worst) { violation } else { worst } }
            }
            Some(_) | None => Self { times: 1, worst: violation },
        }
    }
}

/// Envelope, then policy, then record. The executor carries out the action and reports its outcome
/// by id; the closed record is what the policy learns from, at that moment, and what replay reads.
pub struct Decider<U: UseCase> {
    policy: Box<dyn Policy<U>>,
    admissible: Vec<U::Action>,
    ring: Vec<Record<U>>,
    next: u64,
    clock: u64,
    /// The constraint being broken, not yet said in full.
    broken: Option<Broken>,
    /// Where its decisions are captured, issue and outcome each at its boundary, and its run there; `None`: nothing is done.
    capture: Option<(super::capture::Sink<U>, super::capture::Run)>,
}

impl<U: UseCase> Decider<U> {
    /// `capacity`: how many records it keeps, declared (a view's window, charged like any memory).
    pub fn new(policy: Box<dyn Policy<U>>, capacity: NonZeroUsize) -> Self {
        Self { policy, admissible: Vec::new(), ring: (0..capacity.get()).map(|_| Record::vacant()).collect(), next: 0, clock: 0, broken: None, capture: None } // cold: the decider is built once; its buffers are reused at every decision
    }

    /// Capture every decision from now on: its issue when it is written, its outcome when it arrives.
    pub fn capturing(mut self, sink: &super::capture::Sink<U>) -> Self {
        let run = sink.begin();
        let sink = std::sync::Arc::clone(sink);
        self.capture = Some((sink, run));
        self
    }

    pub fn policy(&self) -> PolicyId {
        self.policy.id()
    }

    /// One of the policy's parameters by name, as it stands now.
    pub fn param(&self, name: &str) -> Option<super::Param> {
        self.policy.param(name)
    }

    /// How many verdicts its policy has reached on what serves ([`super::Policy::verdicts`]).
    pub fn verdicts(&self) -> u64 {
        self.policy.verdicts()
    }

    /// The policy's learned state, appended to `into`, for its owner's saved state.
    pub fn save(&self, into: &mut Vec<u8>) {
        self.policy.save(into);
    }

    /// Resume what the policy learned before; refused bytes leave it as it was.
    pub fn load(&mut self, from: &[u8]) -> Result<(), super::Refused> {
        self.policy.load(from)
    }

    fn slot(&self, id: DecisionId) -> usize {
        (id.0 % self.ring.len() as u64) as usize
    }

    /// The actions the last decision's envelope offered, as it wrote them (a forced gate may write none): what a
    /// caller reads to tell an action never offered from one offered and not chosen.
    pub fn admissible(&self) -> &[U::Action] {
        &self.admissible
    }

    /// Decide in `situation`, which was built from the revisions in `read`.
    pub fn decide(&mut self, situation: &U::Situation, read: &[InputRevision]) -> Decided<U::Action> {
        self.decide_reusing(situation, read, drop)
    }

    /// Give an overwritten terminal's buffers back to its producer. Open records remain untouched.
    pub(crate) fn decide_reusing(&mut self, situation: &U::Situation, read: &[InputRevision], recycle: impl FnOnce(U::Outcome)) -> Decided<U::Action> {
        let id = DecisionId(self.next);
        // The slot this decision would reuse still holds an open one: never overwrite it (its late
        // outcome would vanish before its constraint is checked and the policy learns). Nothing is
        // decided until that outcome arrives (Codex on #6278).
        let reused = &self.ring[self.slot(id)];
        if reused.closed.is_none() && reused.action().is_some() {
            return Decided::Full { open: reused.id };
        }
        self.next += 1;
        self.clock += 1;
        self.admissible.clear();
        let gate = U::envelope(situation, &mut self.admissible);
        let policy = self.policy.id();
        let verdict = match gate {
            Gate::Forced(action) => Verdict::Forced(action),
            Gate::Defer(why) => Verdict::Deferred(why),
            Gate::Choose => {
                let choice = self.policy.choose(situation, &self.admissible);
                match (self.admissible.get(choice.index), self.admissible.first()) {
                    (Some(&action), _) => Verdict::Chosen { action, expected: choice.expected },
                    (None, Some(&first)) => {
                        continuum_base::probe!(class = "sage.decide.refused", use_case = U::NAME, policy = policy.name, index = choice.index, "a policy chose past its admissible actions; the first was taken");
                        Verdict::Refused { action: first, index: choice.index }
                    }
                    // `Choose` with nothing written breaks the envelope's contract: deferred, named.
                    (None, None) => Verdict::Deferred(Deferred { condition: "admissible actions an envelope wrote for Choose", have: 0.0, need: 1.0 }),
                }
            }
        };
        let at = self.slot(id);
        let slot = &mut self.ring[at];
        slot.id = id;
        slot.issued = self.clock;
        slot.closed = None;
        slot.read.clear();
        slot.read.extend_from_slice(read);
        slot.policy = policy;
        slot.verdict = verdict;
        if let Some(old) = slot.outcome.take() { recycle(old); }
        slot.violation = None;
        self.policy.issued(slot, situation);
        if let Some((sink, run)) = &self.capture {
            sink.issued(*run, slot, situation);
        }
        match verdict {
            Verdict::Deferred(why) => Decided::Defer(id, why),
            Verdict::Forced(action) | Verdict::Chosen { action, .. } | Verdict::Refused { action, .. } => Decided::Act(id, action),
            Verdict::Vacant => Decided::Defer(id, Deferred { condition: "a decision that was never made", have: 0.0, need: 1.0 }),
        }
    }

    /// The executor's measured outcome for `id`: the record closes, its constraint is checked, and
    /// the policy learns from it now. `None` when `id` is not an open decision held here.
    pub fn outcome(&mut self, id: DecisionId, outcome: U::Outcome) -> Option<&Record<U>> {
        let at = self.slot(id);
        let slot = &mut self.ring[at];
        if slot.id != id || slot.closed.is_some() || slot.action().is_none() {
            return None;
        }
        self.clock += 1;
        slot.closed = Some(self.clock);
        slot.violation = U::constraint(&outcome);
        if let Some(violation) = slot.violation {
            let broken = Broken::with(self.broken.take(), violation);
            // Said at its 1st, 2nd, 4th, 8th... outcome with its count and its worst: every decision is already in the
            // capture, and one record each was 5,678 of one ledger's 52,101 (the M5, 2026-12-17).
            if broken.times.is_power_of_two() {
                continuum_base::probe!(class = "sage.decide.violated", use_case = U::NAME, constraint = violation.constraint, measured = violation.measured, worst = broken.worst.measured, limit = broken.worst.limit, times = broken.times, decided = id.0 + 1, "outcomes broke their use case's constraint");
            }
            self.broken = Some(broken);
        }
        slot.outcome = Some(outcome);
        self.policy.learn(slot);
        if let (Some((sink, run)), Some(measured)) = (&self.capture, &slot.outcome) {
            sink.terminal(*run, id, measured);
        }
        Some(slot)
    }

    /// The records it holds, in the order they were decided.
    pub fn records(&self) -> impl Iterator<Item = &Record<U>> {
        let first = self.next.saturating_sub(self.ring.len() as u64);
        (first..self.next).map(|id| &self.ring[self.slot(DecisionId(id))]).filter(move |record| record.id.0 >= first)
    }
}

