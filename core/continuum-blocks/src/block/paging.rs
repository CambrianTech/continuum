//! A block's paging history (UNIFIED-PAGING.md, "Every block carries its life"): every move it made, which way, whether
//! its bytes were reused in place or copied, what it cost on the host and on the device, and whether anything read it
//! while it was where a move brought it. A block brought toward its reader and sent away again before any device work
//! read it was moved for nothing; sent back to where it came from that way, it thrashed. The controller prices an
//! eviction with the return it will cost from this record, so hysteresis comes from history, never a constant.
//!
//! [`Paging`] is the record itself, so a holder whose bytes are not a [`super::Block`]'s region keeps the same one: a
//! mind's KV in the engine's native memory records each bind and retire here (continuum-persona-llama), so a hot handoff
//! that reuses her rows reads apart from an eviction and a restore.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use parking_lot::Mutex;

use super::residence::{Arrival, Demanded, Foreign, Generation, Gone, Refused, Release, Residence, Residency};
use super::Placement;

/// The moves a block keeps in its record: enough to see out-and-back, small enough to live in every block.
const KEPT: usize = 8;

/// Which way a move went: toward its reader (a faster tier, or bound to the device), or away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    In,
    Out,
}

/// Whether a move reused the bytes where they lie (a pointer, a view, a region swap) or copied them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carried {
    Reused,
    Copied,
}

/// One move a block made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Move {
    pub from: Placement,
    pub to: Placement,
    pub way: Way,
    pub carried: Carried,
    /// Bytes copied: 0 for a move that reused them.
    pub bytes: u64,
    /// On the host, from asking for the move to its return.
    pub took: Duration,
    /// How many reads it had since the move before this one.
    pub reads_before: u64,
}

/// What its moves one way have cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flow {
    pub moves: u64,
    pub reused: u64,
    pub bytes: u64,
    pub took: Duration,
    /// The device's own time for the copies, as each landed (overlapped backends counted once, by their longest).
    pub device: Duration,
}

/// What a block's moves have cost over its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Paged {
    pub into: Flow,
    pub out: Flow,
    /// Moves away with no read since it arrived: it was brought for nothing.
    pub unread: u64,
    /// Unread moves back to where the move before brought it from: in and out for nothing.
    pub thrashes: u64,
}

impl Paged {
    pub fn moves(&self) -> u64 {
        self.into.moves + self.out.moves
    }

    pub fn bytes(&self) -> u64 {
        self.into.bytes + self.out.bytes
    }
}

/// Its residence and its totals, as one reading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagingNow {
    pub residence: Residence,
    pub total: Paged,
}

/// What a transfer did, as the link that ran it reports it; its direction is the transition it completes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transferred {
    pub from: Placement,
    pub to: Placement,
    pub carried: Carried,
    pub bytes: u64,
    pub took: Duration,
}

impl Transferred {
    fn way(self, way: Way) -> Moving {
        Moving { from: self.from, to: self.to, way, carried: self.carried, bytes: self.bytes, took: self.took }
    }
}

/// A move as its maker reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moving {
    pub from: Placement,
    pub to: Placement,
    pub way: Way,
    pub carried: Carried,
    pub bytes: u64,
    pub took: Duration,
}

#[derive(Default)]
struct Kept {
    recent: VecDeque<Move>,
    total: Paged,
    /// Where it is now: changed with its record under one lock, so no reader sees a move half-recorded.
    residency: Residency,
}

/// A holder's moves and the reads between them.
#[derive(Default)]
pub struct Paging {
    reads: AtomicU64,
    kept: Mutex<Kept>,
}

impl Paging {
    /// Device work read it once (a pin was taken).
    pub fn read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    /// Device work read it `n` times since the last report (a mind's decode steps while bound).
    pub fn reads(&self, n: u64) {
        self.reads.fetch_add(n, Ordering::Relaxed);
    }

    /// Where it is now and what its moves have cost, read together under its one lock.
    pub fn now(&self) -> PagingNow {
        let kept = self.kept.lock();
        PagingNow { residence: kept.residency.now(), total: kept.total }
    }

    /// Something will read it: a new request, a join of one in flight, a demand kept through a release, or nothing.
    pub fn demand(&self) -> Demanded {
        self.kept.lock().residency.demand()
    }

    /// The pager claimed room for its request and starts it moving in.
    pub fn arriving(&self) -> Result<Arrival, Refused> {
        self.kept.lock().residency.arriving()
    }

    /// Its transfer in landed: usable now, and the move recorded with it. Another block's transfer changes nothing.
    pub fn arrived(&self, t: Arrival, done: Transferred) -> Result<(), Foreign<Arrival>> {
        let mut kept = self.kept.lock();
        kept.residency.arrived(t)?;
        self.record(&mut kept, done.way(Way::In));
        Ok(())
    }

    /// Its transfer in failed: the demand stands as a new generation.
    pub fn failed(&self, t: Arrival) -> Result<Generation, Foreign<Arrival>> {
        self.kept.lock().residency.failed(t)
    }

    /// The pager starts a release.
    pub fn releasing(&self) -> Result<Release, Refused> {
        self.kept.lock().residency.releasing()
    }

    /// Its release completed: gone, or requested anew if wanted meanwhile; the move recorded with it.
    pub fn released(&self, t: Release, done: Transferred) -> Result<Gone, Foreign<Release>> {
        let mut kept = self.kept.lock();
        let gone = kept.residency.released(t)?;
        self.record(&mut kept, done.way(Way::Out));
        Ok(gone)
    }

    /// The device refused its release: it stayed resident.
    pub fn kept(&self, t: Release) -> Result<(), Foreign<Release>> {
        self.kept.lock().residency.kept(t)
    }

    /// It moved.
    pub fn moved(&self, m: Moving) {
        let mut kept = self.kept.lock();
        self.record(&mut kept, m);
    }

    fn record(&self, kept: &mut Kept, m: Moving) {
        let reads_before = self.reads.swap(0, Ordering::AcqRel);
        let Kept { recent, total, .. } = kept;
        // away, unread since a move brought it here: that move was for nothing; back where it came from, a thrash
        if m.way == Way::Out && reads_before == 0 {
            if let Some(last) = recent.back().filter(|last| last.way == Way::In) {
                total.unread += 1;
                if last.from == m.to {
                    total.thrashes += 1;
                }
            }
        }
        let flow = match m.way {
            Way::In => &mut total.into,
            Way::Out => &mut total.out,
        };
        flow.moves += 1;
        flow.reused += u64::from(m.carried == Carried::Reused);
        flow.bytes += m.bytes;
        flow.took += m.took;
        if recent.len() == KEPT {
            recent.pop_front();
        }
        recent.push_back(Move { from: m.from, to: m.to, way: m.way, carried: m.carried, bytes: m.bytes, took: m.took, reads_before });
    }

    /// The device timed an earlier move's copies one way, once they landed.
    pub fn device_landed(&self, way: Way, device: Duration) {
        let mut kept = self.kept.lock();
        match way {
            Way::In => kept.total.into.device += device,
            Way::Out => kept.total.out.device += device,
        }
    }

    /// Its recent moves, oldest first.
    pub fn recent(&self) -> Vec<Move> {
        self.kept.lock().recent.iter().copied().collect()
    }

    pub fn total(&self) -> Paged {
        self.kept.lock().total
    }
}
