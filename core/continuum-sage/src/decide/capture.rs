//! A decider's decisions as a capture (docs/architecture/SELECTION.md; Joel, 2026-11-29: "iterate on real runs";
//! Codex, 2026-11-29: record issuance and completion separately, at their actual boundaries, under one decision id).
//!
//! Every decision is two events through `continuum-base`'s capture sink: `Issued` (its situation, verdict, chooser and
//! the revisions it read) when the decider writes it, and `Terminal` (its outcome) when the outcome arrives. A capture
//! that wrote only on completion would lose a decision still running at a window's end, and leak its later outcome into
//! a replay of that window. With no sink attached nothing is copied, so a use case deciding every step pays nothing.
//!
//! A reader reconstructs what the live decider saw at a cutoff ([`at_cutoff`]): each decision pending, terminal, or
//! carried in (its outcome arrived in the window, its issue before it). It works over any [`Boundary`]: the live events
//! here, and the frames `continuum-capture` decodes from disk, so the replay rule has one owner.

use std::time::Instant;

use continuum_base::capture::{At, CaptureSink};
use continuum_flow::dataflow::InputRevision;

use super::policy::PolicyId;
use super::record::{DecisionId, Record, Verdict};
use super::use_case::UseCase;

/// A decision as the decider wrote it: what it saw and what was chosen, by whom.
#[derive(Debug)]
pub struct Issue<U: UseCase> {
    pub id: DecisionId,
    pub situation: U::Situation,
    pub verdict: Verdict<U::Action>,
    pub policy: PolicyId,
    pub read: Vec<InputRevision>,
}

/// One boundary of one decision.
#[derive(Debug)]
pub enum DecisionEvent<U: UseCase> {
    Issued(Issue<U>),
    Terminal { id: DecisionId, outcome: U::Outcome },
}

impl<U: UseCase> DecisionEvent<U> {
    /// The issue of `record`, copied (only when a sink is attached).
    pub fn issued(record: &Record<U>) -> Self {
        let mut situation = U::empty(); // cold: copied only while a capture is attached
        U::retain(&mut situation, &record.situation);
        Self::Issued(Issue { id: record.id, situation, verdict: record.verdict, policy: record.policy, read: record.read.clone() })
    }
}

/// Which decision an event belongs to, and which boundary of it: what [`at_cutoff`] reads, from live events or decoded
/// frames alike.
pub trait Boundary {
    type Issue;
    type Outcome;
    fn decision(&self) -> DecisionId;
    fn boundary(&self) -> Side<'_, Self::Issue, Self::Outcome>;
}

/// One boundary, borrowed.
#[derive(Debug, Clone, Copy)]
pub enum Side<'e, I, O> {
    Issued(&'e I),
    Terminal(&'e O),
}

impl<U: UseCase> Boundary for DecisionEvent<U> {
    type Issue = Issue<U>;
    type Outcome = U::Outcome;
    fn decision(&self) -> DecisionId {
        match self {
            Self::Issued(issue) => issue.id,
            Self::Terminal { id, .. } => *id,
        }
    }
    fn boundary(&self) -> Side<'_, Issue<U>, U::Outcome> {
        match self {
            Self::Issued(issue) => Side::Issued(issue),
            Self::Terminal { outcome, .. } => Side::Terminal(outcome),
        }
    }
}

/// Where a decider's decisions go: a capture sink of its events, attached or not.
pub type Sink<U> = std::sync::Arc<dyn CaptureSink<DecisionEvent<U>>>;

/// Record `event` on `sink`, stamped now: the moment it happened, on the producer's clock.
pub fn emit<U: UseCase>(sink: &Sink<U>, event: DecisionEvent<U>) {
    sink.record(Instant::now(), event);
}

/// A decision as a capture shows it at a cutoff, borrowing the events it came from.
#[derive(Debug, Clone, Copy)]
pub enum Standing<'e, I, O> {
    /// Issued at or before the cutoff; no outcome yet. Work the window ended inside of: never closed by a later outcome.
    Pending(&'e I),
    /// Issued and closed by the cutoff.
    Terminal(&'e I, &'e O),
    /// Closed in the window, issued before it began: in flight at the window's start, carried in.
    CarriedIn(&'e O),
}

/// Every decision in `events` (one capture's, in the order they happened, each at its time) as the live decider saw it
/// at `cutoff`: an event after the cutoff is not seen, so a decision whose outcome came later is still pending.
pub fn at_cutoff<'e, E: Boundary + 'e>(events: impl IntoIterator<Item = (At, &'e E)>, cutoff: At) -> Vec<(DecisionId, Standing<'e, E::Issue, E::Outcome>)> {
    let mut standings: Vec<(DecisionId, Standing<'e, E::Issue, E::Outcome>)> = Vec::new();
    for (at, event) in events {
        if at > cutoff {
            break;
        }
        let id = event.decision();
        match event.boundary() {
            Side::Issued(issue) => standings.push((id, Standing::Pending(issue))),
            Side::Terminal(outcome) => match standings.iter_mut().find(|(seen, _)| *seen == id) {
                Some((_, standing)) => {
                    if let Standing::Pending(issue) = *standing {
                        *standing = Standing::Terminal(issue, outcome);
                    }
                }
                None => standings.push((id, Standing::CarriedIn(outcome))),
            },
        }
    }
    standings
}
