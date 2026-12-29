//! The records the account keeps over its horizon, oldest first, with the admissions that outlive it.

use std::collections::VecDeque;

use continuum_engine::ai::RequestId;

use super::held::Settled;
use super::part::HORIZON_MS;
use super::{Loss, Record};

/// The kept records, and the admissions pruned past the horizon whose turn had not ended.
pub(super) struct Kept {
    records: VecDeque<Record<RequestId>>,
    /// Admissions pruned past the horizon whose turn had not ended: her demand stays in every window until her end is
    /// pruned in turn (Codex: Sahar had been running past the two-hour horizon).
    open: Vec<Record<RequestId>>,
}

impl Kept {
    pub(super) const fn new() -> Self {
        Self { records: VecDeque::new(), open: Vec::new() }
    }

    /// Keep `record`, and let go of every record older than the horizon before it.
    pub(super) fn keep(&mut self, record: Record<RequestId>) {
        let horizon = record.at().saturating_sub(HORIZON_MS);
        while self.records.front().is_some_and(|oldest| oldest.at() < horizon) {
            let Some(oldest) = self.records.pop_front() else { break };
            match &oldest {
                // an admission whose turn has not ended stays open: her demand is still in every window
                Record::Began { turn, .. } if !self.records.iter().any(|later| ends(later, turn)) => self.open.push(oldest),
                // her end pruned in turn: her admission goes with it
                Record::Finished { turn, .. } | Record::Unanswered { turn, .. } => self.open.retain(|began| !matches!(began, Record::Began { turn: open, .. } if open == turn)),
                _ => {}
            }
        }
        self.records.push_back(record);
    }

    /// What the log made of a record: said, it is kept; never taken, it is kept (a window over it in this process is
    /// whole) and marked lost for a later process.
    pub(super) fn settle(&mut self, settled: Settled) {
        match settled {
            Settled::Said(record) => self.keep(record),
            Settled::Lost(record) => {
                let at = record.at();
                self.keep(record);
                self.keep(Record::Lost { since: at, at, loss: Loss::Unrecorded });
            }
        }
    }

    /// The records inside the horizon, oldest first.
    pub(super) fn recent(&self) -> impl Iterator<Item = &Record<RequestId>> {
        self.records.iter()
    }

    /// Every kept record: the open admissions pruned past the horizon, then the records.
    pub(super) fn iter(&self) -> impl Iterator<Item = &Record<RequestId>> {
        self.open.iter().chain(self.records.iter())
    }
}

fn ends(record: &Record<RequestId>, turn: &RequestId) -> bool {
    matches!(record, Record::Finished { turn: ended, .. } | Record::Unanswered { turn: ended, .. } if ended == turn)
}
