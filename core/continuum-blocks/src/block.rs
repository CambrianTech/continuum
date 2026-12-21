//! [`Block`]: what a consumer holds. Its key is the consumer's own (a mind, a model shard, an expert),
//! so this crate depends on no consumer. A block knows its region and where its bytes are now, and a
//! [`Pin`] keeps it where it is while device work reads it.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

/// How many times any block's placement changed in this process: the generation of the page table. A plan made
/// over placements stays true while this has not moved, so a reader re-ranks only after a move, never per call.
static PLACEMENTS: AtomicU64 = AtomicU64::new(0);

/// The page table's generation now.
pub fn placements() -> u64 {
    PLACEMENTS.load(Ordering::Acquire)
}

mod paging;
mod residence;

pub use paging::{Carried, Flow, Move, Moving, Paged, Paging, PagingNow, Transferred, Way};
pub use residence::{Arrival, Demanded, Foreign, Generation, Gone, Refused, Release, Residence};

use crate::{Region, TierKind};

/// Where a block's bytes are right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    /// In memory on this tier: a device may read them where they lie.
    Resident(TierKind),
    /// Written back to the drive; their next touch reads them in (a mapped block demoted to `Flash`).
    Paged,
}

impl Placement {
    /// How near its reader it is: device-addressable memory, then pinned host, pageable host, the drive's mapping,
    /// written back. A move up this order goes in; down it goes out.
    fn nearness(self) -> u8 {
        match self {
            Self::Resident(TierKind::Unified | TierKind::Vram) => 4,
            Self::Resident(TierKind::Pinned) => 3,
            Self::Resident(TierKind::Ram) => 2,
            Self::Resident(TierKind::Flash) => 1,
            Self::Paged => 0,
        }
    }
}

/// A consumer's block: its key, its region, how many pins hold it in place, and its paging history.
pub struct Block<K> {
    key: K,
    region: Region,
    placement: Placement,
    pins: AtomicU32,
    paging: Paging,
}

impl<K> Block<K> {
    /// A block for `key` in `region`, resident on the region's tier.
    pub fn new(key: K, region: Region) -> Self {
        let placement = Placement::Resident(region.tier());
        Self { key, region, placement, pins: AtomicU32::new(0), paging: Paging::default() }
    }

    pub fn key(&self) -> &K {
        &self.key
    }

    pub fn region(&self) -> &Region {
        &self.region
    }

    pub fn region_mut(&mut self) -> &mut Region {
        &mut self.region
    }

    pub fn placement(&self) -> Placement {
        self.placement
    }

    fn place(&mut self, placement: Placement) {
        if self.placement != placement {
            PLACEMENTS.fetch_add(1, Ordering::AcqRel);
        }
        self.placement = placement;
    }

    /// A move landed: it is at `to` now, having moved `bytes` in `took`, and its paging history says so.
    pub(crate) fn landed(&mut self, to: Placement, bytes: usize, took: std::time::Duration) {
        let from = self.placement;
        self.place(to);
        if from != to {
            let way = if to.nearness() >= from.nearness() { Way::In } else { Way::Out };
            let carried = if bytes == 0 { Carried::Reused } else { Carried::Copied };
            self.paging.moved(Moving { from, to, way, carried, bytes: bytes as u64, took }); // usize to u64: lossless on every target we build
        }
    }

    /// Put it at `placement` without a move (a test's starting state).
    #[cfg(test)]
    pub(crate) fn set_placement(&mut self, placement: Placement) {
        self.place(placement);
    }

    /// Trade regions (and so placements) with `other`: each holds the other's memory, no byte moved, and each
    /// records the move it made.
    pub(crate) fn swap_region(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.region, &mut other.region);
        let (mine, theirs) = (self.placement, other.placement);
        self.landed(theirs, 0, std::time::Duration::ZERO);
        other.landed(mine, 0, std::time::Duration::ZERO);
    }

    /// Its recent moves, oldest first.
    pub fn moves(&self) -> Vec<Move> {
        self.paging.recent()
    }

    /// What its moves have cost over its life, with the unread moves and thrashes among them.
    pub fn paged(&self) -> Paged {
        self.paging.total()
    }

    /// Device work that outlives a borrow (an `InFlight` read) holds the count directly.
    #[cfg(test)]
    pub(crate) fn pins_for_test(&self, n: u32) {
        self.pins.fetch_add(n, Ordering::AcqRel);
    }

    /// Hold the block in place: while the pin lives, no link moves it.
    pub fn pin(&self) -> Pin<'_, K> {
        self.pins.fetch_add(1, Ordering::AcqRel);
        self.paging.read();
        Pin { block: self }
    }

    pub fn pinned(&self) -> bool {
        self.pins.load(Ordering::Acquire) > 0
    }
}

/// While held, its block does not move.
pub struct Pin<'b, K> {
    block: &'b Block<K>,
}

impl<K> Drop for Pin<'_, K> {
    fn drop(&mut self) {
        self.block.pins.fetch_sub(1, Ordering::AcqRel);
    }
}
