//! What waits to be written of one mind, in order, and what is seen of it while a disk is slow.
//!
//! A gauge and no claim: what memory is really held is measured from the allocator and the OS (SHARED-RESOURCES.md), and an id
//! array waiting here may be the engine's own, so these bytes are never summed across minds as memory used, nor
//! those waiting added to those being written: one array may be in both.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::Told;
use crate::keeper::Sent;

#[derive(Default)]
pub(super) struct Backlog {
    waiting: VecDeque<(Instant, Told)>,
    /// How many times what waits names each id array, by its allocation: each is kept alive by what names it here.
    named: HashMap<usize, usize>,
    /// The logical bytes of the arrays in `named`, each once.
    id_bytes: u64,
    writing: Option<Writing>,
    /// Whether anything waited on a write since her last was idle: only then is there something to say.
    behind: bool,
}

#[derive(Clone, Copy)]
struct Writing {
    since: Instant,
    id_bytes: u64,
}

/// A backlog as it is now. The two counts of bytes may share an array: never one sum.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Gauge {
    pub waiting: usize,
    pub waiting_id_bytes: u64,
    pub oldest: Option<Duration>,
    pub writing: Option<Written>,
}

/// What is being written: its logical id bytes, and for how long it has been.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Written {
    pub id_bytes: u64,
    pub since: Duration,
}

impl Backlog {
    pub(super) fn push(&mut self, told: Told, now: Instant) {
        self.behind |= self.writing.is_some();
        for ids in arrays(&told) {
            let named = self.named.entry(allocation(ids)).or_default();
            *named += 1;
            if *named == 1 {
                self.id_bytes += bytes(ids);
            }
        }
        self.waiting.push_back((now, told));
    }

    /// The next to write: it is being written from `now`, until [`Self::wrote`].
    pub(super) fn next(&mut self, now: Instant) -> Option<Told> {
        let (_, told) = self.waiting.pop_front()?;
        let (mut before, mut id_bytes) = (None, 0);
        for ids in arrays(&told) {
            if let Some(named) = self.named.get_mut(&allocation(ids)) {
                *named -= 1;
                if *named == 0 {
                    self.named.remove(&allocation(ids));
                    self.id_bytes -= bytes(ids);
                }
            }
            // it names two at most: the second is counted unless it is the first again
            if before.replace(allocation(ids)) != Some(allocation(ids)) {
                id_bytes += bytes(ids);
            }
        }
        self.writing = Some(Writing { since: now, id_bytes });
        Some(told)
    }

    /// What was being written no longer is: written, refused, or lost with a panic.
    pub(super) fn wrote(&mut self) {
        self.writing = None;
    }

    /// What is to be said of it: `None` while no turn of hers has had to wait.
    pub(super) fn gauge(&self, now: Instant) -> Option<Gauge> {
        self.behind.then(|| Gauge {
            waiting: self.waiting.len(),
            waiting_id_bytes: self.id_bytes,
            oldest: self.waiting.front().map(|(since, _)| now.saturating_duration_since(*since)),
            writing: self.writing.map(|writing| Written { id_bytes: writing.id_bytes, since: now.saturating_duration_since(writing.since) }),
        })
    }
}

fn arrays(told: &Told) -> impl Iterator<Item = &Arc<[i32]>> {
    let (sent, wrote) = match told {
        Told::Ended(turn) => (
            match &turn.sent {
                Sent::Whole(ids) | Sent::After { tail: ids, .. } => Some(ids),
                Sent::Unsaid => None,
            },
            Some(&turn.wrote),
        ),
        Told::Restored { ids, .. } => (Some(ids), None),
    };
    sent.into_iter().chain(wrote)
}

fn allocation(ids: &Arc<[i32]>) -> usize {
    ids.as_ptr().addr()
}

fn bytes(ids: &Arc<[i32]>) -> u64 {
    size_of_val::<[i32]>(ids) as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    // what this catches (Codex, on e7295640): one id array waiting twice counted twice, or let go with the first of the two; and a
    // backlog that never reads empty again.
    #[test]
    fn an_array_waiting_twice_is_counted_once_until_the_last_of_them_goes() -> Result<(), &'static str> {
        let restored = |ids: &Arc<[i32]>| Told::Restored { stream: Uuid::nil(), generation: Uuid::nil(), ids: Arc::clone(ids) };
        let (shared, own): (Arc<[i32]>, Arc<[i32]>) = ([1; 100].into(), [1; 100].into());
        let at = Instant::now();
        let later = |seconds| at + Duration::from_secs(seconds);
        let mut hers = Backlog::default();
        hers.push(restored(&own), at);
        hers.next(at).ok_or("the first is there")?;
        assert_eq!(hers.gauge(at), None, "a turn written as it came waited for nothing");
        hers.push(restored(&shared), later(1));
        hers.push(restored(&shared), later(2));
        hers.push(restored(&own), later(3));
        let said = |waiting, waiting_id_bytes, oldest: Option<u64>, writing: Option<u64>| Some(Gauge {
            waiting,
            waiting_id_bytes,
            oldest: oldest.map(Duration::from_secs),
            writing: writing.map(|seconds| Written { id_bytes: 400, since: Duration::from_secs(seconds) }),
        });
        assert_eq!(hers.gauge(later(4)), said(3, 800, Some(3), Some(4)), "two arrays, equal in their ids, are two");
        hers.wrote();
        hers.next(later(4)).ok_or("the shared one, once")?;
        assert_eq!(hers.gauge(later(5)), said(2, 800, Some(3), Some(1)));
        hers.wrote();
        hers.next(later(5)).ok_or("and again")?;
        assert_eq!(hers.gauge(later(5)), said(1, 400, Some(2), Some(0)));
        hers.wrote();
        hers.next(later(6)).ok_or("the last")?;
        hers.wrote();
        assert_eq!(hers.gauge(later(6)), said(0, 0, None, None), "drained, it is said to be");
        Ok(())
    }
}
