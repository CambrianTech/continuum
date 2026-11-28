//! The history: every trial of a contest and its outcome, attributed by trial id (SELECTION.md, "The classes").
//!
//! Every change is written to its [`Journal`] before it is applied, so a crash between a trial's assignment and its
//! outcome restores the trial exactly ([`History::recover`]): the same id, contestant revision, regime and propensity,
//! still open. An outcome is accepted once; a second for the same trial, or one for a trial it never assigned, is
//! answered as itself and changes nothing. The durable journal is the ORM's (no SQL outside it); the journal here is
//! the seam, and the tests' journal keeps its entries in memory.

use super::trial::{ContestantId, Trial, TrialId};

/// One journaled change, in the order it happened.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry<const N: usize> {
    Assigned(Trial),
    Closed { id: TrialId, outcome: [f64; N] },
}

/// Where a history's changes are kept, so they survive a crash.
pub trait Journal<const N: usize> {
    /// Keep `entry` durably before the history applies it.
    fn append(&mut self, entry: &Entry<N>);
    /// Every entry kept, in order.
    fn entries(&self) -> &[Entry<N>];
}

/// What closing a trial did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    Accepted,
    /// It had its outcome already: the first stands.
    Duplicate,
    /// No such trial was assigned.
    Unknown,
}

/// What assigning a trial did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assigned {
    Accepted,
    /// A trial with this id exists: ids are unique within a contest.
    Taken,
}

/// A trial, open or closed with its outcome.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Record<const N: usize> {
    pub trial: Trial,
    pub outcome: Option<[f64; N]>,
}

/// A contest's trials, in the order they were assigned.
pub struct History<J, const N: usize> {
    journal: J,
    records: Vec<Record<N>>,
}

impl<J: Journal<N>, const N: usize> History<J, N> {
    /// A history over `journal`, rebuilt from whatever the journal holds: after a crash, every trial assigned before it
    /// is back, the open ones still open.
    pub fn recover(journal: J) -> Self {
        let mut records: Vec<Record<N>> = Vec::new();
        for entry in journal.entries() {
            match *entry {
                Entry::Assigned(trial) => {
                    if !records.iter().any(|record| record.trial.id == trial.id) {
                        records.push(Record { trial, outcome: None });
                    }
                }
                Entry::Closed { id, outcome } => {
                    if let Some(record) = records.iter_mut().find(|record| record.trial.id == id && record.outcome.is_none()) {
                        record.outcome = Some(outcome);
                    }
                }
            }
        }
        Self { journal, records }
    }

    /// Assign `trial`: journaled, then held open until its outcome arrives.
    pub fn assign(&mut self, trial: Trial) -> Assigned {
        if self.records.iter().any(|record| record.trial.id == trial.id) {
            return Assigned::Taken;
        }
        self.journal.append(&Entry::Assigned(trial));
        self.records.push(Record { trial, outcome: None });
        Assigned::Accepted
    }

    /// The outcome of trial `id`, however late: accepted once; a duplicate or an unknown trial changes nothing.
    pub fn close(&mut self, id: TrialId, outcome: [f64; N]) -> Closed {
        let Some(at) = self.records.iter().position(|record| record.trial.id == id) else { return Closed::Unknown };
        if self.records[at].outcome.is_some() {
            return Closed::Duplicate;
        }
        self.journal.append(&Entry::Closed { id, outcome });
        self.records[at].outcome = Some(outcome);
        Closed::Accepted
    }

    /// Every trial, in the order assigned.
    pub fn records(&self) -> &[Record<N>] {
        &self.records
    }

    /// A trial by id.
    pub fn trial(&self, id: TrialId) -> Option<&Record<N>> {
        self.records.iter().find(|record| record.trial.id == id)
    }

    /// The settled outcomes of `contestant`: the longest run of its trials, in the order they were assigned, that have
    /// all closed. What a differentiator compares: a late outcome of an early trial can never change a prefix already
    /// judged, so a look's data is fixed once it is taken (a prefix of whatever had closed would change under a late
    /// completion, an extra look in disguise).
    pub fn settled(&self, contestant: ContestantId) -> impl Iterator<Item = [f64; N]> + '_ {
        self.records.iter().filter(move |record| record.trial.contestant == contestant).map_while(|record| record.outcome)
    }

    pub fn journal(&self) -> &J {
        &self.journal
    }

    /// Give the journal back (the tests' crash: the history is gone, its journal is not).
    pub fn into_journal(self) -> J {
        self.journal
    }
}
