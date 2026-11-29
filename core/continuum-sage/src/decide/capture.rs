//! A decider's decisions as a capture (docs/architecture/SELECTION.md; Joel, 2026-11-29: "iterate on real runs";
//! Codex, 2026-11-29: record issuance and completion separately, at their actual boundaries, under one decision id).
//!
//! Every decision is two events through `continuum-base`'s capture sink: `Issued` (its situation, verdict, chooser and
//! the revisions it read) when the decider writes it, and `Terminal` (its outcome) when the outcome arrives. A capture
//! that wrote only on completion would lose a decision still running at a window's end, and leak its later outcome into
//! a replay of that window. With no sink attached nothing is copied, so a use case deciding every step pays nothing.
//!
//! A reader reconstructs what the live decider saw at a cutoff ([`at_cutoff`]): each decision pending, terminal, or
//! carried in (its outcome arrived in the window, its issue before it). The durable side is `continuum-capture`'s
//! (binary frames through its SAGE write-behind); a replay takes only a complete interval.

use std::time::Instant;

use continuum_base::capture::{At, CaptureSink, Stamped};
use continuum_flow::dataflow::InputRevision;

use super::policy::PolicyId;
use super::record::{DecisionId, Record, Verdict};
use super::use_case::UseCase;

/// One boundary of one decision.
#[derive(Debug)]
pub enum DecisionEvent<U: UseCase> {
    /// The decider wrote it: what it saw and what was chosen, by whom.
    Issued { id: DecisionId, situation: U::Situation, verdict: Verdict<U::Action>, policy: PolicyId, read: Vec<InputRevision> },
    /// Its outcome arrived.
    Terminal { id: DecisionId, outcome: U::Outcome },
}

impl<U: UseCase> DecisionEvent<U> {
    /// The issue of `record`, copied (only when a sink is attached).
    pub fn issued(record: &Record<U>) -> Self {
        let mut situation = U::empty(); // cold: copied only while a capture is attached
        U::retain(&mut situation, &record.situation);
        Self::Issued { id: record.id, situation, verdict: record.verdict, policy: record.policy, read: record.read.clone() }
    }

    pub fn id(&self) -> DecisionId {
        match self {
            Self::Issued { id, .. } | Self::Terminal { id, .. } => *id,
        }
    }
}

/// Where a decider's decisions go: a capture sink of its events, attached or not.
pub type Sink<U> = std::sync::Arc<dyn CaptureSink<DecisionEvent<U>>>;

/// Record `event` on `sink`, stamped now: the moment it happened, on the producer's clock.
pub fn emit<U: UseCase>(sink: &Sink<U>, event: DecisionEvent<U>) {
    sink.record(Instant::now(), event);
}

/// A decision as a capture shows it at a cutoff.
#[derive(Debug)]
pub enum Standing<U: UseCase> {
    /// Issued at or before the cutoff; no outcome yet. Work the window ended inside of: never closed by a later outcome.
    Pending { situation: U::Situation, verdict: Verdict<U::Action>, policy: PolicyId },
    /// Issued and closed by the cutoff.
    Terminal { situation: U::Situation, verdict: Verdict<U::Action>, policy: PolicyId, outcome: U::Outcome },
    /// Closed in the window, issued before it began: in flight at the window's start, carried in.
    CarriedIn { outcome: U::Outcome },
}

/// Every decision in `events` (one capture's events, in the order they happened) as the live decider saw it at
/// `cutoff`: events after the cutoff are not seen, so a decision whose outcome came later is still pending.
pub fn at_cutoff<U: UseCase>(events: &[Stamped<DecisionEvent<U>>], cutoff: At) -> Vec<(DecisionId, Standing<U>)> {
    let mut standings: Vec<(DecisionId, Standing<U>)> = Vec::new();
    for stamped in events.iter().take_while(|stamped| stamped.at <= cutoff) {
        match &stamped.event {
            DecisionEvent::Issued { id, situation, verdict, policy, .. } => {
                let mut kept = U::empty(); // cold: a replay reader, off the decider's path
                U::retain(&mut kept, situation);
                standings.push((*id, Standing::Pending { situation: kept, verdict: *verdict, policy: *policy }));
            }
            DecisionEvent::Terminal { id, outcome } => match standings.iter_mut().find(|(at, _)| at == id) {
                Some((_, standing)) => {
                    if let Standing::Pending { situation, verdict, policy } = standing {
                        let mut kept = U::empty(); // cold: a replay reader, off the decider's path
                        U::retain(&mut kept, situation);
                        *standing = Standing::Terminal { situation: kept, verdict: *verdict, policy: *policy, outcome: *outcome };
                    }
                }
                None => standings.push((*id, Standing::CarriedIn { outcome: *outcome })),
            },
        }
    }
    standings
}
