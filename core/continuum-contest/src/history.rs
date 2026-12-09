//! The history: every trial of a contest, every attempt at it, and its outcome (SELECTION.md, "The classes", "The grid").
//!
//! A trial is the logical unit: assigned once, counted once. An attempt is one execution of it, on a node and its
//! hardware; a lease that expires mid-run is retried as another attempt, and the first attempt's result may still arrive
//! late (Codex, 2026-11-28). The first outcome returned closes the trial; a later one from another attempt is kept with
//! that attempt, `Agreed` or `Disagreed`, and a disagreement is surfaced with both outcomes and both nodes, never dropped.
//! Ids are unique across the grid (a trial's island and its sequence there), so another island's records imported here
//! ([`History::import`]) merge by id: a champion's trials, migrated away and back, count once.
//!
//! Every change is written to its [`Journal`] before it is applied, so a crash restores every trial and attempt exactly
//! ([`History::recover`]). The durable journal is the ORM's (no SQL outside it); the journal here is the seam.

use std::collections::HashMap;

use super::measure::Observed;
use super::trial::{Attempt, ContestantId, Trial, TrialId};

/// One journaled change, in the order it happened.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Entry<const N: usize> {
    Assigned(Trial),
    Attempted(Attempt),
    Returned {
        attempt: Attempt,
        outcome: Observed<N>,
    },
}

/// Where a history's changes are kept, so they survive a crash.
pub trait Journal<const N: usize> {
    /// Keep `entry` durably before the history applies it.
    fn append(&mut self, entry: &Entry<N>);
    /// Every entry kept, in order.
    fn entries(&self) -> &[Entry<N>];
}

/// What assigning a trial did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Assigned {
    Accepted,
    /// A trial with this id exists: ids are unique across the grid.
    Taken,
}

/// What starting an attempt did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Attempted {
    Accepted,
    /// That attempt of that trial exists already.
    Taken,
    /// No such trial was assigned.
    Unknown,
}

/// What an attempt's outcome did.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Returned<const N: usize> {
    /// The trial's first outcome: it closes the trial, counted once.
    Accepted,
    /// A later attempt's outcome, equal to the one that closed the trial.
    Agreed,
    /// A later attempt's outcome that differs: kept, and surfaced with the one that closed the trial.
    Disagreed {
        closed: Observed<N>,
        late: Observed<N>,
    },
    /// This attempt returned already: the first stands.
    Duplicate,
    /// No such trial, or no such attempt of it.
    Unknown,
}

/// What importing another island's records added here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Imported {
    pub trials: u64,
    pub attempts: u64,
    pub outcomes: u64,
    pub disagreements: u64,
}

/// One attempt and what it returned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Run<const N: usize> {
    pub attempt: Attempt,
    pub outcome: Option<Observed<N>>,
}

/// The attempt that closed a trial, and the outcome it closed it with: one state, never two flags.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Closing<const N: usize> {
    pub by: Attempt,
    pub outcome: Observed<N>,
}

/// A trial, its attempts, and the attempt that closed it with its outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct Record<const N: usize> {
    pub trial: Trial,
    pub runs: Vec<Run<N>>,
    /// The attempt whose outcome returned first, and that outcome: authoritative, carried with the record so an
    /// island importing it counts the same outcome the origin counted (Codex on e340d2d353).
    pub closed: Option<Closing<N>>,
}

/// A disagreement between two attempts at one trial: which closed it, which differed, and with what.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Disagreement<const N: usize> {
    pub closed_by: Attempt,
    pub closed: Observed<N>,
    pub late: Attempt,
    pub differed: Observed<N>,
}

/// A contest's trials, in the order they were assigned.
pub struct History<J, const N: usize> {
    /// Where each trial is in `records`: a lookup per change, never a scan.
    index: HashMap<TrialId, usize>,
    journal: J,
    records: Vec<Record<N>>,
}

impl<J: Journal<N>, const N: usize> History<J, N> {
    /// A history over `journal`, rebuilt from whatever it holds: after a crash, every trial and attempt recorded before
    /// it is back, the open ones still open.
    pub fn recover(journal: J) -> Self {
        let entries: Vec<Entry<N>> = journal.entries().to_vec(); // cold: once, at recovery
        let mut history = Self {
            journal,
            index: HashMap::new(),
            records: Vec::new(),
        };
        for entry in entries {
            // a journal holds only changes that were accepted when written, so each replays as accepted
            match entry {
                Entry::Assigned(trial) => drop(history.apply_assigned(trial)),
                Entry::Attempted(attempt) => drop(history.apply_attempted(attempt)),
                Entry::Returned { attempt, outcome } => {
                    drop(history.apply_returned(attempt, outcome))
                }
            }
        }
        history
    }

    /// Assign `trial`: journaled, then held open until an attempt returns.
    pub fn assign(&mut self, trial: Trial) -> Assigned {
        if self.record(trial.id).is_some() {
            return Assigned::Taken;
        }
        self.journal.append(&Entry::Assigned(trial));
        self.apply_assigned(trial)
    }

    /// Start `attempt` at its trial: a first run, or a retry after a lease expired.
    pub fn attempt(&mut self, attempt: Attempt) -> Attempted {
        match self.record(attempt.trial) {
            None => return Attempted::Unknown,
            Some(record) if record.runs.iter().any(|run| run.attempt.seq == attempt.seq) => {
                return Attempted::Taken
            }
            Some(_) => {}
        }
        self.journal.append(&Entry::Attempted(attempt));
        self.apply_attempted(attempt)
    }

    /// What `attempt` returned, however late: the trial's first outcome closes it; a later one is agreed or disagreed.
    pub fn returned(&mut self, attempt: Attempt, outcome: Observed<N>) -> Returned<N> {
        let Some(record) = self.record(attempt.trial) else {
            return Returned::Unknown;
        };
        match record.runs.iter().find(|run| run.attempt == attempt) {
            None => return Returned::Unknown,
            Some(run) if run.outcome.is_some() => return Returned::Duplicate,
            Some(_) => {}
        }
        self.journal.append(&Entry::Returned { attempt, outcome });
        self.apply_returned(attempt, outcome)
    }

    /// Merge another island's records: a trial not here is added; a trial here gains the attempts and outcomes it did
    /// not have; nothing is counted twice. Each change is journaled like any other.
    pub fn import(&mut self, records: &[Record<N>]) -> Imported {
        let mut imported = Imported::default();
        for record in records {
            if self.assign(record.trial) == Assigned::Accepted {
                imported.trials += 1;
            }
            for run in &record.runs {
                if self.attempt(run.attempt) == Attempted::Accepted {
                    imported.attempts += 1;
                }
            }
            // the closing attempt's outcome first, so this island closes the trial with the outcome the origin did;
            // every other attempt's after it, agreed or disagreed against that one
            let closed_by = record.closed.map(|closed| closed.by);
            let closing = record
                .runs
                .iter()
                .filter(|run| Some(run.attempt) == closed_by);
            let others = record
                .runs
                .iter()
                .filter(|run| Some(run.attempt) != closed_by);
            for run in closing.chain(others) {
                let Some(outcome) = run.outcome else { continue };
                match self.returned(run.attempt, outcome) {
                    Returned::Accepted | Returned::Agreed => imported.outcomes += 1,
                    Returned::Disagreed { .. } => {
                        imported.outcomes += 1;
                        imported.disagreements += 1;
                    }
                    Returned::Duplicate | Returned::Unknown => {} // here already, or for an attempt this island never held
                }
            }
        }
        imported
    }

    fn record(&self, id: TrialId) -> Option<&Record<N>> {
        self.index.get(&id).and_then(|at| self.records.get(*at))
    }

    fn apply_assigned(&mut self, trial: Trial) -> Assigned {
        if self.record(trial.id).is_some() {
            return Assigned::Taken;
        }
        self.index.insert(trial.id, self.records.len());
        self.records.push(Record {
            trial,
            runs: Vec::new(),
            closed: None,
        });
        Assigned::Accepted
    }

    fn apply_attempted(&mut self, attempt: Attempt) -> Attempted {
        let Some(record) = self
            .index
            .get(&attempt.trial)
            .and_then(|at| self.records.get_mut(*at))
        else {
            return Attempted::Unknown;
        };
        if record.runs.iter().any(|run| run.attempt.seq == attempt.seq) {
            return Attempted::Taken;
        }
        record.runs.push(Run {
            attempt,
            outcome: None,
        });
        Attempted::Accepted
    }

    fn apply_returned(&mut self, attempt: Attempt, outcome: Observed<N>) -> Returned<N> {
        let Some(record) = self
            .index
            .get(&attempt.trial)
            .and_then(|at| self.records.get_mut(*at))
        else {
            return Returned::Unknown;
        };
        let Some(run) = record.runs.iter_mut().find(|run| run.attempt == attempt) else {
            return Returned::Unknown;
        };
        if run.outcome.is_some() {
            return Returned::Duplicate;
        }
        run.outcome = Some(outcome);
        match record.closed {
            None => {
                record.closed = Some(Closing {
                    by: attempt,
                    outcome,
                });
                Returned::Accepted
            }
            Some(closed) if closed.outcome == outcome => Returned::Agreed,
            Some(closed) => Returned::Disagreed {
                closed: closed.outcome,
                late: outcome,
            },
        }
    }

    /// Every trial, in the order assigned.
    pub fn records(&self) -> &[Record<N>] {
        &self.records
    }

    /// A trial by id.
    pub fn trial(&self, id: TrialId) -> Option<&Record<N>> {
        self.record(id)
    }

    /// Every trial whose attempts returned different outcomes: the attempt that closed it, and each that differed.
    pub fn disagreements(&self) -> impl Iterator<Item = Disagreement<N>> + '_ {
        self.records.iter().flat_map(|record| {
            record
                .runs
                .iter()
                .filter_map(move |run| match (record.closed, run.outcome) {
                    (Some(closed), Some(differed))
                        if run.attempt != closed.by && differed != closed.outcome =>
                    {
                        Some(Disagreement {
                            closed_by: closed.by,
                            closed: closed.outcome,
                            late: run.attempt,
                            differed,
                        })
                    }
                    _ => None,
                })
        })
    }

    /// The settled outcomes of `contestant`: the longest run of its trials, in the order they were assigned, that have
    /// all closed. What a differentiator compares: a late outcome of an early trial can never change a prefix already
    /// judged, so a look's data is fixed once it is taken (a prefix of whatever had closed would change under a late
    /// completion, an extra look in disguise).
    pub fn settled(&self, contestant: ContestantId) -> impl Iterator<Item = Observed<N>> + '_ {
        self.records
            .iter()
            .filter(move |record| record.trial.contestant == contestant)
            .map_while(|record| record.closed.map(|closed| closed.outcome))
    }

    pub fn journal(&self) -> &J {
        &self.journal
    }

    /// Give the journal back (the tests' crash: the history is gone, its journal is not).
    pub fn into_journal(self) -> J {
        self.journal
    }
}

/// A journal kept in memory only: a history over it survives no restart. For a contest whose trials are themselves
/// recorded elsewhere (a decider's records), and for tests; a contest that must survive a crash journals through the
/// ORM (the durable journal, not built yet).
#[derive(Debug, Default)]
pub struct Volatile<const N: usize>(Vec<Entry<N>>);

impl<const N: usize> Journal<N> for Volatile<N> {
    fn append(&mut self, entry: &Entry<N>) {
        self.0.push(*entry);
    }
    fn entries(&self) -> &[Entry<N>] {
        &self.0
    }
}
