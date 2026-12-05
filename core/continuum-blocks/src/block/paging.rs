//! A block's paging history (UNIFIED-PAGING.md, "Every block carries its life"): every move it made, what it cost, and
//! whether anything read it between moves. A block moved again before any device work read it was moved for nothing;
//! moved back to where it came from unread, it thrashed. The controller prices an eviction with the return it will
//! cost from this record, so hysteresis comes from history, never a constant.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use super::Placement;

/// The moves a block keeps in its record: enough to see out-and-back, small enough to live in every block.
const KEPT: usize = 8;

/// One move a block made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub from: Placement,
    pub to: Placement,
    pub bytes: usize,
    pub took: Duration,
    /// How many reads (pins) it had between the move before this one and this one.
    pub reads_before: u64,
}

/// What a block's moves have cost over its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paged {
    pub moves: u64,
    pub bytes: u64,
    pub took: Duration,
    /// Moves with no read since the move before.
    pub unread: u64,
    /// Unread moves back to where the move before took it from: out and back for nothing.
    pub thrashes: u64,
}

#[derive(Default)]
struct Kept {
    recent: VecDeque<Move>,
    total: Paged,
}

/// Its moves and the reads between them.
#[derive(Default)]
pub(super) struct Paging {
    reads: AtomicU64,
    kept: Mutex<Kept>,
}

impl Paging {
    /// Device work read it (a pin was taken).
    pub(super) fn read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    /// It moved from `from` to `to`.
    pub(super) fn moved(&self, from: Placement, to: Placement, bytes: usize, took: Duration) {
        let reads_before = self.reads.swap(0, Ordering::AcqRel);
        let mut kept = self.kept.lock();
        let back = kept.recent.back().is_some_and(|last| last.from == to);
        let Kept { recent, total } = &mut *kept;
        total.moves += 1;
        total.bytes += bytes as u64; // usize to u64: lossless on every target we build
        total.took += took;
        if reads_before == 0 && !recent.is_empty() {
            total.unread += 1;
            if back {
                total.thrashes += 1;
            }
        }
        if recent.len() == KEPT {
            recent.pop_front();
        }
        recent.push_back(Move { from, to, bytes, took, reads_before });
    }

    pub(super) fn recent(&self) -> Vec<Move> {
        self.kept.lock().recent.iter().copied().collect()
    }

    pub(super) fn total(&self) -> Paged {
        self.kept.lock().total
    }
}
