//! A decider's decisions as a capture (docs/architecture/SELECTION.md; Joel, 2026-11-29: "iterate on real runs";
//! Codex, 2026-11-29: record issuance and completion separately, at their actual boundaries, under one decision id).
//!
//! Every decision is two boundaries handed to the decider's [`DecisionSink`]: its issue (situation, verdict, chooser
//! and the revisions it read) when the decider writes it, and its outcome when that arrives. A capture that wrote only
//! on completion would lose a decision still running at a window's end, and leak its later outcome into a replay of
//! that window. The sink borrows the decider's own record: whatever it keeps it encodes or copies itself, so a durable
//! sink writes straight from the record and nothing is copied for it (Joel, 2026-11-29: no needless conversions). With
//! no sink attached the decider does nothing at all.
//!
//! The sink numbers each decider that attaches to it (a [`Run`]), so a rebuilt decider, whose ids start again, never
//! collides with the one before it: a decision's [`Key`] is its run and its id.
//!
//! A reader reconstructs what the live decider saw at a cutoff ([`at_cutoff`]): each decision pending, terminal, or
//! carried in (its outcome arrived in the window, its issue before it). It works over any [`Boundary`]: the frames
//! `continuum-capture` decodes from disk and the copies a test sink keeps, so the replay rule has one owner.


use continuum_base::capture::At;

use super::record::{DecisionId, Record};
use super::use_case::UseCase;

/// One decider's attachment to a sink, numbered by the sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Run(pub u64);

/// A decision, unique within its sink: its decider's run and its id there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub run: Run,
    pub id: DecisionId,
}

/// Where a decider's decisions go: each boundary as it happens, borrowed from the decider. The sink stamps each with its
/// own clock under its own writer, so the order it records is the order they happened, whoever produced them.
pub trait DecisionSink<U: UseCase>: Send + Sync {
    /// A new decider attaches: its run, unique in this sink.
    fn begin(&self) -> Run;
    /// `record` was issued, now, in `situation` (borrowed from its owner: the sink writes what it keeps of it, once).
    fn issued(&self, run: Run, record: &Record<U>, situation: &U::Situation);
    /// Decision `id` of `run` closed with `outcome`, now.
    fn terminal(&self, run: Run, id: DecisionId, outcome: &U::Outcome);
}

/// A decider's sink, shared.
pub type Sink<U> = std::sync::Arc<dyn DecisionSink<U>>;

/// Which decision an event belongs to, and which boundary of it: what [`at_cutoff`] reads.
pub trait Boundary {
    type Issue;
    type Outcome;
    fn key(&self) -> Key;
    fn boundary(&self) -> Side<'_, Self::Issue, Self::Outcome>;
}

/// One boundary, borrowed.
#[derive(Debug, Clone, Copy)]
pub enum Side<'e, I, O> {
    Issued(&'e I),
    Terminal(&'e O),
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
pub fn at_cutoff<'e, E: Boundary + 'e>(events: impl IntoIterator<Item = (At, &'e E)>, cutoff: At) -> Vec<(Key, Standing<'e, E::Issue, E::Outcome>)> {
    let mut standings: Vec<(Key, Standing<'e, E::Issue, E::Outcome>)> = Vec::new();
    let mut index: std::collections::HashMap<Key, usize> = std::collections::HashMap::new();
    for (at, event) in events {
        if at > cutoff {
            break;
        }
        let key = event.key();
        match event.boundary() {
            Side::Issued(issue) => {
                index.insert(key, standings.len());
                standings.push((key, Standing::Pending(issue)));
            }
            Side::Terminal(outcome) => match index.get(&key).and_then(|at| standings.get_mut(*at)) {
                Some((_, standing)) => {
                    if let Standing::Pending(issue) = *standing {
                        *standing = Standing::Terminal(issue, outcome);
                    }
                }
                None => standings.push((key, Standing::CarriedIn(outcome))),
            },
        }
    }
    standings
}

/// A sink that keeps a copy of each boundary in a bounded ring, for tests: the one place a capture copies.
#[cfg(test)]
pub mod retained {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use continuum_base::capture::{CaptureSink, Ring};

    use super::super::record::{DecisionId, Record, Verdict};
    use super::super::use_case::UseCase;
    use super::{Boundary, DecisionSink, Key, Run, Side};

    /// A decision as its decider wrote it, copied.
    #[derive(Debug)]
    pub struct Issue<U: UseCase> {
        pub key: Key,
        pub situation: U::Situation,
        pub verdict: Verdict<U::Action>,
    }

    /// One boundary of one decision, copied.
    #[derive(Debug)]
    pub enum Event<U: UseCase> {
        Issued(Issue<U>),
        Terminal { key: Key, outcome: U::Outcome },
    }

    impl<U: UseCase> Boundary for Event<U> {
        type Issue = Issue<U>;
        type Outcome = U::Outcome;
        fn key(&self) -> Key {
            match self {
                Self::Issued(issue) => issue.key,
                Self::Terminal { key, .. } => *key,
            }
        }
        fn boundary(&self) -> Side<'_, Issue<U>, U::Outcome> {
            match self {
                Self::Issued(issue) => Side::Issued(issue),
                Self::Terminal { outcome, .. } => Side::Terminal(outcome),
            }
        }
    }

    /// Copies of every boundary, in a ring.
    pub struct Retained<U: UseCase> {
        pub ring: Ring<Event<U>>,
        runs: AtomicU64,
    }

    impl<U: UseCase> Retained<U> {
        pub fn new(capacity: std::num::NonZeroUsize) -> Self {
            Self { ring: Ring::new(capacity), runs: AtomicU64::new(0) }
        }
    }

    impl<U: UseCase> DecisionSink<U> for Retained<U>
    where
        U::Situation: Clone,
        Event<U>: Send,
    {
        fn begin(&self) -> Run {
            Run(self.runs.fetch_add(1, Ordering::Relaxed))
        }
        fn issued(&self, run: Run, record: &Record<U>, situation: &U::Situation) {
            self.ring.record(Instant::now(), Event::Issued(Issue { key: Key { run, id: record.id }, situation: situation.clone(), verdict: record.verdict }));
        }
        fn terminal(&self, run: Run, id: DecisionId, outcome: &U::Outcome) {
            self.ring.record(Instant::now(), Event::Terminal { key: Key { run, id }, outcome: outcome.clone() });
        }
    }
}
