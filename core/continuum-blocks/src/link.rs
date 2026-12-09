//! How a block's bytes move between tiers (UNIFIED-PAGING.md, "Link"). Every move is one of the things
//! the hardware already does: a pointer, or the OS's paging of a mapped file. Never a copy loop.
//!
//! - [`Link`]: starts one block's move to a placement and answers at once with its [`Transfer`] (its
//!   [`Completion`] lands on its own). [`Mapping`] is the link between a host tier and
//!   `Flash` for a block backed by a file mapping: demote writes its dirty pages back and lets the OS
//!   drop them; promote asks the OS to read it ahead. Its region never changes.
//! - [`Exchange`]: two blocks swap regions (the Core's switch, #6264): the stream's block and a parked
//!   mind's trade memory by pointer, and no byte moves.

use std::time::{Duration, Instant};

use crate::{Backing, Block, Placement, Region, TierKind};

/// Why a link did not move a block. The block is left exactly where it was.
#[derive(Debug, thiserror::Error)]
pub enum LinkRefusal {
    #[error("the block is pinned: device work still reads it where it is")]
    Pinned,
    #[error("the block is not backed by a file mapping, so this link cannot page it")]
    NotMapped,
    #[error("the block is already {0:?}")]
    AlreadyThere(Placement),
    #[error("the OS refused the move: {0}")]
    Io(#[from] std::io::Error),
    #[error("no room on the grant owner at {0:?}: the region stays where it is")]
    Unclaimed(Placement),
}

/// What a move did, for the Streamer's measured link rates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    pub bytes: usize,
    pub took: Duration,
}

/// Whether a transfer's every byte has landed (UNIFIED-PAGING.md, `Completion`). A link that moves synchronously
/// (the OS's paging) is landed when it starts; a DMA's is its device event, which tells the Streamer itself.
pub trait Completion: Send {
    fn landed(&self) -> bool;
    /// Block until the device is done with both regions (a CUDA event synchronize). Only a transfer dropped before
    /// it landed calls this (its owner shutting down or letting the block go): the device may still read the
    /// source and write the destination, so neither returns to its tier first (Codex, 2026-11-26).
    fn settle(&self);
}

/// A transfer done when it started.
pub struct Landed;

impl Completion for Landed {
    fn landed(&self) -> bool {
        true
    }
    fn settle(&self) {}
}

/// One transfer a link started: one block's bytes, when it began, its completion, and the region it fills when the
/// move lands in new memory (a DMA into device memory). Until it lands the block keeps its source region, charged and
/// valid; at landing its owner (the Streamer) gives the block the destination, and the source returns to its tier on
/// drop. A refused or abandoned move leaves the block exactly where it was.
pub struct Transfer {
    pub bytes: usize,
    pub started: Instant,
    pub to: Placement,
    done: Box<dyn Completion>,
    into: Option<Region>,
    /// The tier its own region is in once it lands (a move in place to a resident tier).
    retier: Option<TierKind>,
}

impl Transfer {
    /// A move in place: the block's own region changes tier (the OS's paging, a retag).
    pub fn in_place(bytes: usize, started: Instant, to: Placement, done: Box<dyn Completion>) -> Self {
        Self { bytes, started, to, done, into: None, retier: None }
    }

    /// A move in place whose region is in `tier` once it lands.
    fn retiered(mut self, tier: TierKind) -> Self {
        self.retier = Some(tier);
        self
    }

    /// A move into `into`, a region the destination tier reserved before the copy began.
    pub fn into_region(started: Instant, to: Placement, done: Box<dyn Completion>, into: Region) -> Self {
        Self { bytes: into.len(), started, to, done, into: Some(into), retier: None }
    }

    pub fn landed(&self) -> bool {
        self.done.landed()
    }

    /// Wait for its device to finish, on the caller's own worker (a component that has nothing else to do until it
    /// lands); it is landed after.
    pub fn settle(&self) {
        self.done.settle();
    }

    /// Give `block` what landed: its new region (if the move filled one) and placement, and what it moved. A
    /// transfer not yet landed is handed back untouched.
    pub fn land<K>(mut self, block: &mut Block<K>, now: Instant) -> Result<Moved, Self> {
        if !self.landed() {
            return Err(self);
        }
        if let Some(into) = self.into.take() {
            drop(std::mem::replace(block.region_mut(), into)); // the source goes back to its tier only now
        }
        if let Some(tier) = self.retier {
            block.region_mut().set_tier(tier);
        }
        let took = now.saturating_duration_since(self.started);
        block.landed(self.to, self.bytes, took);
        block.region().claim_moved(self.to);
        Ok(Moved { bytes: self.bytes, took })
    }
}

impl Drop for Transfer {
    /// A transfer let go before it landed waits for its device, so its destination (held here) and its source (held
    /// beside it by its owner, dropped after it) never return to their tiers under a live copy.
    fn drop(&mut self) {
        if !self.done.landed() {
            continuum_base::probe!(class = "blocks.transfer.settled_on_drop", bytes = self.bytes, "a transfer dropped before its fence: waiting for the device before its regions go");
            self.done.settle();
        }
    }
}

/// How one block's bytes go from one tier to another: one adapter per pair, each one transfer of one block by what
/// the hardware already does (a pointer, the OS's paging, a DMA), never a copy loop, a staging copy or an encoding.
/// It starts the move and answers at once; the move lands on its own. A start reads the block, never changes it:
/// readers keep reading while the OS or the device moves the bytes, and only the landing (brief, under the slab's
/// write lock) gives the block its new region, tier and placement.
pub trait Link<K>: Send + Sync {
    fn name(&self) -> &'static str;
    fn start(&self, block: &Block<K>, to: Placement) -> Result<Transfer, LinkRefusal>;
}

/// Between a host tier (`Unified`, `Ram`) and `Flash`, for a mapped block: the OS's own paging.
pub struct Mapping;

impl<K> Link<K> for Mapping {
    fn name(&self) -> &'static str {
        "mapping"
    }

    fn start(&self, block: &Block<K>, to: Placement) -> Result<Transfer, LinkRefusal> {
        if block.pinned() {
            return Err(LinkRefusal::Pinned);
        }
        if block.placement() == to {
            return Err(LinkRefusal::AlreadyThere(to));
        }
        if !matches!(block.region().backing(), Backing::Mapped(_)) {
            return Err(LinkRefusal::NotMapped);
        }
        // a mapped block is never device memory, and Flash is where Paged already puts it
        if let Placement::Resident(TierKind::Flash | TierKind::Vram | TierKind::Pinned) = to {
            return Err(LinkRefusal::AlreadyThere(to));
        }
        // the destination is charged before a byte moves there; a refusal leaves everything where it was
        block.region().claim_reserve(to).map_err(|refused| LinkRefusal::Unclaimed(refused.to))?;
        let started = Instant::now();
        let Backing::Mapped(map) = block.region().backing() else { return Err(LinkRefusal::NotMapped) };
        let paged = match to {
            Placement::Paged => map.demote(),
            Placement::Resident(_) => map.promote(),
        };
        let bytes = map.len();
        if let Err(refused) = paged {
            block.region().claim_unreserved(to);
            return Err(refused.into());
        }
        let moved = Transfer::in_place(bytes, started, to, Box::new(Landed)); // the OS's paging returns when it is done
        Ok(match to {
            Placement::Resident(tier) => moved.retiered(tier),
            Placement::Paged => moved,
        })
    }
}

/// Two blocks trade regions: each now holds the other's memory, and no byte is copied.
pub struct Exchange;

impl Exchange {
    pub fn swap<K>(&self, a: &mut Block<K>, b: &mut Block<K>) -> Result<(), LinkRefusal> {
        if a.pinned() || b.pinned() {
            return Err(LinkRefusal::Pinned);
        }
        a.swap_region(b);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Region, Way};

    fn pattern(i: usize) -> u8 {
        (i % 251) as u8
    }

    // what this catches (UNIFIED-PAGING.md, "Every Link" validator): a mapped block that comes back
    // from flash with any byte changed, a link that copies or re-maps (its address moves), and a
    // demote of a pinned block. Prints the measured rate for the Streamer's link table.
    #[test]
    fn a_mapped_block_pages_to_flash_and_back_byte_identical_at_the_same_address() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let bytes = 64 * 1024 * 1024;
        let mut region = Region::mapped(TierKind::Unified, &dir.path().join("mind.kv"), bytes, &crate::fixtures::holder()).expect("test: a mapped region");
        for (i, b) in region.as_mut_slice().iter_mut().enumerate() {
            *b = pattern(i);
        }
        let mut block = Block::new("mind a", region);
        let at = block.region().as_ptr();
        let host = Block::new("host", Region::host(TierKind::Unified, 8, 8).expect("test: host"));
        assert!(matches!(Mapping.start(&host, Placement::Paged), Err(LinkRefusal::NotMapped)), "host memory has no file to page to");
        let down = Mapping.start(&block, Placement::Paged).expect("test: demote").land(&mut block, Instant::now()).ok().expect("test: the OS paging lands when it returns");
        assert_eq!(block.placement(), Placement::Paged);
        let up = Mapping.start(&block, Placement::Resident(TierKind::Unified)).expect("test: promote").land(&mut block, Instant::now()).ok().expect("test: the OS paging lands when it returns");
        assert_eq!(block.region().as_ptr(), at, "paging never moves her address");
        assert!(block.region().as_slice().iter().enumerate().all(|(i, &b)| b == pattern(i)), "byte-identical after flash");
        let gbps = |m: Moved| m.bytes as f64 / m.took.as_secs_f64().max(1e-9) / 1e9;
        eprintln!("mapping: 64 MiB demote {:.2} ms ({:.2} GB/s), promote {:.2} ms", down.took.as_secs_f64() * 1e3, gbps(down), up.took.as_secs_f64() * 1e3);
    }

    // what this catches (UNIFIED-PAGING "Every block carries its life"): a block brought back in and paged out again
    // with no read between, counted as a thrash in its own history (the move in bought nothing), and the same round trip
    // with a read between, which is not. Being away unread is not a thrash: nothing reads a block that is away.
    #[test]
    fn a_block_moved_in_and_out_unread_records_a_thrash() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let region = Region::mapped(TierKind::Unified, &dir.path().join("m.kv"), 64 * 1024, &crate::fixtures::holder()).expect("test: a region");
        let mut block = Block::new(1u32, region);
        let resident = Placement::Resident(TierKind::Unified);
        let go = |block: &mut Block<u32>, to| {
            Mapping.start(block, to).expect("test: a move").land(block, Instant::now()).ok().expect("test: the OS paging lands when it returns");
        };
        go(&mut block, Placement::Paged);
        go(&mut block, resident);
        assert_eq!((block.paged().moves(), block.paged().unread), (2, 0), "away and back: nothing is wasted yet");
        go(&mut block, Placement::Paged);
        assert_eq!((block.paged().moves(), block.paged().unread, block.paged().thrashes), (3, 1, 1), "in and out unread: a thrash");
        go(&mut block, resident);
        drop(block.pin()); // device work read it
        go(&mut block, Placement::Paged);
        assert_eq!(block.paged().thrashes, 1, "moved out after a read: no new thrash");
        let last = *block.moves().last().expect("test: its moves are kept");
        assert_eq!((last.from, last.to, last.way, last.reads_before), (resident, Placement::Paged, Way::Out, 1));
        assert_eq!((block.paged().into.moves, block.paged().out.moves), (2, 3), "counted per direction");
    }

    // what this catches (Codex 2026-12-05): a hot handoff that reuses a mind's rows counted apart from an eviction and a
    // restore that copy them, each direction's bytes and device time kept on its own side, for a holder whose bytes are
    // not a block's region (a mind's KV in the engine's own memory).
    #[test]
    fn a_reused_handoff_reads_apart_from_a_copied_eviction() {
        use crate::{Carried, Moving, Paging};
        let paging = Paging::default();
        let (device, host) = (Placement::Resident(TierKind::Vram), Placement::Resident(TierKind::Ram));
        let ms = std::time::Duration::from_millis;
        paging.moved(Moving { from: device, to: device, way: Way::In, carried: Carried::Reused, bytes: 0, took: ms(1) });
        paging.reads(7);
        paging.moved(Moving { from: device, to: host, way: Way::Out, carried: Carried::Copied, bytes: 4096, took: ms(9) });
        paging.device_landed(Way::Out, ms(5));
        paging.moved(Moving { from: host, to: device, way: Way::In, carried: Carried::Copied, bytes: 4096, took: ms(8) });
        let total = paging.total();
        assert_eq!((total.into.moves, total.into.reused, total.into.bytes), (2, 1, 4096), "in: one reused, one restored");
        assert_eq!((total.out.moves, total.out.reused, total.out.bytes, total.out.device), (1, 0, 4096, ms(5)), "out: one copied eviction, device-timed");
        assert_eq!(paging.recent()[1].reads_before, 7, "the steps that read her while bound");
        assert_eq!(total.unread, 0, "read before she left: no wasted move");
    }

    // what this catches: a pinned block moved while device work reads it.
    #[test]
    fn a_pinned_block_never_moves() {
        let dir = tempfile::tempdir().expect("test: a temp dir");
        let region = Region::mapped(TierKind::Unified, &dir.path().join("m.kv"), 4096, &crate::fixtures::holder()).expect("test: a region");
        let block = Block::new(1u32, region);
        let pin = block.pin();
        // the pin is a shared borrow, so a mutable move cannot even be written while it lives; the
        // count covers device work that outlives a borrow (InFlight)
        drop(pin);
        block.pins_for_test(1);
        assert!(matches!(Mapping.start(&block, Placement::Paged), Err(LinkRefusal::Pinned)));
        assert_eq!(block.placement(), Placement::Resident(TierKind::Unified), "left where it was");
    }

    // what this catches (the Core's switch, #6264): an exchange that copies instead of trading memory,
    // or that moves a pinned block.
    #[test]
    fn an_exchange_trades_memory_by_pointer() {
        let mut stream = Block::new("stream", Region::host(TierKind::Unified, 1 << 20, 64).expect("test: host"));
        let mut parked = Block::new("parked", Region::host(TierKind::Unified, 1 << 20, 64).expect("test: host"));
        stream.region_mut().as_mut_slice()[0] = 7;
        let (s, p) = (stream.region().as_ptr(), parked.region().as_ptr());
        Exchange.swap(&mut stream, &mut parked).expect("test: exchange");
        assert_eq!((stream.region().as_ptr(), parked.region().as_ptr()), (p, s), "each holds the other's memory");
        assert_eq!(parked.region().as_slice()[0], 7, "her bytes went with her memory, not copied");
        parked.pins_for_test(1);
        assert!(matches!(Exchange.swap(&mut stream, &mut parked), Err(LinkRefusal::Pinned)));
    }

    /// A device the test finishes: records whether it was asked to settle.
    struct Device(std::sync::Arc<std::sync::atomic::AtomicBool>);

    impl Completion for Device {
        fn landed(&self) -> bool {
            false
        }
        fn settle(&self) {
            self.0.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    // what this catches (Codex, 2026-11-26): a DMA let go before its fence (its owner shutting down, the block let
    // go) returning its destination, and the source after it, to their tiers while the device still copies.
    #[test]
    fn a_transfer_dropped_before_its_fence_waits_for_the_device() {
        let settled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let into = Region::host(TierKind::Vram, 4096, 64).expect("test: a destination");
        let transfer = Transfer::into_region(Instant::now(), Placement::Resident(TierKind::Vram), Box::new(Device(std::sync::Arc::clone(&settled))), into);
        drop(transfer);
        assert!(settled.load(std::sync::atomic::Ordering::Acquire), "the destination went back only after the device settled");
    }
}
