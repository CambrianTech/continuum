//! Records waiting for the account's log writer. At boot the account starts before the node's capture writer, so the
//! first records said have nowhere to go yet. They wait here in arrival order, are said oldest first once the writer
//! takes them, and are let go as lost only when no later process could read them back.

use std::collections::VecDeque;

use continuum_engine::ai::RequestId;

use super::log::Unrecorded;
use super::part::HORIZON_MS;
use super::Record;

/// What became of a record offered to the log.
pub(super) enum Settled {
    /// The log took it: a later process reads it back.
    Said(Record<RequestId>),
    /// The log never will: this process still holds it, a later one sees a loss.
    Lost(Record<RequestId>),
}

/// The records the log has not taken yet, oldest first.
#[derive(Default)]
pub(super) struct Held {
    waiting: VecDeque<Record<RequestId>>,
}

impl Held {
    pub(super) const fn new() -> Self {
        Self { waiting: VecDeque::new() }
    }

    /// Hold `record` without offering it: a record of this process's boot, said when the next record is offered.
    pub(super) fn hold(&mut self, record: Record<RequestId>) {
        self.waiting.push_back(record);
    }

    /// The held records, oldest first: every window reads them like any other record.
    pub(super) fn iter(&self) -> impl Iterator<Item = &Record<RequestId>> {
        self.waiting.iter()
    }

    /// Offer `record` to the log through `say`, behind everything already held, and hand `settled` each record that
    /// left: said, or lost. With no writer yet an arrival costs one attempt (the oldest held), never a replay of the
    /// backlog; a held record older than any reload reads is let go as lost.
    pub(super) fn offer(
        &mut self,
        record: Record<RequestId>,
        mut say: impl FnMut(&Record<RequestId>) -> Result<(), Unrecorded>,
        mut settled: impl FnMut(Settled),
    ) {
        let at = record.at();
        while self.waiting.front().is_some_and(|held| held.at().saturating_add(HORIZON_MS) < at) {
            let Some(held) = self.waiting.pop_front() else { break };
            settled(Settled::Lost(held));
        }
        while let Some(held) = self.waiting.front() {
            let said = say(held);
            if let Err(Unrecorded::NoWriterYet) = said {
                break;
            }
            let Some(held) = self.waiting.pop_front() else { break };
            settled(match said {
                Ok(()) | Err(Unrecorded::NoWriterYet) => Settled::Said(held),
                Err(Unrecorded::WriterGone) => Settled::Lost(held),
            });
        }
        if !self.waiting.is_empty() {
            self.waiting.push_back(record); // still no writer: behind the older ones
            return;
        }
        match say(&record) {
            Ok(()) => settled(Settled::Said(record)),
            Err(Unrecorded::NoWriterYet) => self.waiting.push_back(record),
            Err(Unrecorded::WriterGone) => settled(Settled::Lost(record)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn memory(at: u64) -> Record<RequestId> {
        Record::Memory { at, free: 0, ours: None }
    }

    // what this catches (the M5, 2026-12-23 01:16:05Z: two vitals.account.unrecorded at boot; Codex on #6521): records
    // said before boot starts the node capture writer counted lost instead of held, so a later process misses the
    // segment naming the build; a held backlog replayed on every arrival (N(N+1)/2 attempts); a flush out of order; and
    // a held record kept past what any reload reads.
    #[test]
    fn records_offered_before_the_writer_starts_are_held_then_said_in_order_once() {
        let mut held = Held::new();
        let now = 1_000_000;
        let (mut attempts, mut written, mut lost) = (0usize, Vec::new(), 0usize);
        held.hold(memory(now));
        for i in 0..1000 {
            held.offer(memory(now + i), |_| { attempts += 1; Err(Unrecorded::NoWriterYet) }, |_| lost += 1);
        }
        assert_eq!((held.iter().count(), attempts, lost), (1001, 1000, 0), "everything is held, one attempt per arrival, nothing lost while no writer runs yet");
        held.offer(memory(now + 1000), |record| { written.push(record.at()); Ok(()) }, |settled| assert!(matches!(settled, Settled::Said(_))));
        let mut expected = vec![now];
        expected.extend((0..=1000).map(|i| now + i));
        assert_eq!((written, held.iter().count()), (expected, 0), "once the writer takes them, every held record is said once, oldest first, then the new one");
        held.hold(memory(now));
        let mut let_go = Vec::new();
        held.offer(memory(now + HORIZON_MS + 1), |_| Err(Unrecorded::NoWriterYet), |settled| let_go.push(matches!(settled, Settled::Lost(_))));
        assert_eq!((let_go, held.iter().count()), (vec![true], 1), "a held record past what any reload reads is let go as lost; only the new one waits");
    }
}
