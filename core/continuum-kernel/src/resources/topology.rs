//! Where blocks' forms live on this node (UNIFIED-PAGING.md, "Given less at any tier, at any time"): each region a
//! block's home asks for is a lease on the one ledger, taken on the fastest host tier the live board has room on at
//! that moment (memory, else flash), and released when the region drops. Nothing is read at launch and kept: every
//! region reads the board as it is now, so a game that starts takes memory from the next region's choice, and one that
//! stops gives it back. Moving what already lives on a tier down and back up is the pager's; choosing where new forms
//! start is this.

use std::sync::Arc;

use continuum_blocks::{Claim, ClaimRefused, Hold, MappedRegion, Placement, Region, RegionRefusal, Regions, TierKind};

use super::daemon::{LeaseGuard, ResourceDaemon};
use super::lease::{LeaseRequest, ReclaimPolicy, ResourceKind};

/// The consumer every blocks' region is leased to on the board.
pub const BLOCKS_CONSUMER_ID: &str = "blocks";

/// The consumer a working form's drive backing is leased to: a turn's forms, a frame's rows, anything made in a scratch
/// file by [`Regions::region`]. Apart from [`BLOCKS_CONSUMER_ID`] on the disk axis so it can hold a floor there
/// ([`working_floor`]) that a named file's growth stops short of.
pub const WORKING_CONSUMER_ID: &str = "blocks.working";

/// The consumer a region refused on `tier` was asking as: what a turn parked on that refusal reads [`room_for`] with.
pub fn region_consumer(tier: TierKind) -> &'static str {
    match tier {
        TierKind::Flash => WORKING_CONSUMER_ID,
        TierKind::Unified | TierKind::Vram | TierKind::Pinned | TierKind::Ram => BLOCKS_CONSUMER_ID,
    }
}

/// A region's leases, held by the region and released when it drops (after its memory is returned). A region is a
/// file mapping, so its backing can hold every byte on the drive wherever it is: that lease is held for its life
/// (Codex's review of 33c0c6503f). While it is resident it also holds memory: reserved before a link brings it
/// back (refused, it stays on flash), released when a link takes it to flash, so the board counts it where it is.
struct Leased {
    daemon: Arc<ResourceDaemon>,
    /// Held only to be released when the region drops: the file's drive bytes, wherever the region is. `None` for
    /// a region over a file another holder made ([`Regions::opened`]): those drive bytes are its maker's.
    _backing: Option<LeaseGuard>,
    memory: Option<LeaseGuard>,
    bytes: u64,
    /// A working form's bytes on its volume's count, from the grant until the region drops.
    _working: Option<working_floor::Counted>,
}

impl Claim for Leased {
    /// Memory is leased before a region is brought back to it; a refusal keeps it on flash. Going to flash needs
    /// nothing new: its backing is already held.
    fn reserve(&mut self, to: Placement) -> Result<(), ClaimRefused> {
        let Placement::Resident(tier @ (TierKind::Unified | TierKind::Ram | TierKind::Pinned | TierKind::Vram)) = to else { return Ok(()) };
        if self.memory.is_some() {
            return Ok(());
        }
        let kind = memory_kind(tier);
        match self.daemon.acquire_guarded(&lease(kind, self.bytes)) {
            Ok(memory) => {
                self.memory = Some(memory);
                Ok(())
            }
            Err(refused) => {
                continuum_base::probe!(class = "blocks.region.promotion_refused", kind = ?kind, bytes = self.bytes, refused = ?refused, "no room in memory for a region on flash: it stays there");
                Err(ClaimRefused { to })
            }
        }
    }

    fn moved(&mut self, to: Placement) {
        if let Placement::Paged | Placement::Resident(TierKind::Flash) = to {
            self.memory = None; // released as it goes
        }
    }

    fn unreserved(&mut self, to: Placement) {
        if let Placement::Resident(_) = to {
            self.memory = None; // the OS did not bring it back: the memory reserved for it returns
        }
    }
}

/// Whether `consumer` would find `bytes` on `tier` on `daemon`'s board now: the test a turn parked on a
/// refusal's tier reads to know when to try again (a turn refused device memory never wakes for free disk).
pub fn room_for(daemon: &ResourceDaemon, consumer: &str, tier: TierKind, bytes: u64) -> bool {
    match tier {
        TierKind::Flash => scratch::flash_room(daemon, consumer, bytes),
        memory => daemon.available_for(consumer, memory_kind(memory)) >= bytes,
    }
}

/// The ledger kind a resident tier's bytes are counted as.
fn memory_kind(tier: TierKind) -> ResourceKind {
    match tier {
        TierKind::Vram => ResourceKind::Vram,
        TierKind::Unified | TierKind::Ram | TierKind::Pinned | TierKind::Flash => ResourceKind::Ram,
    }
}

/// A pinned lease for a region's life: the guard releases it when the region drops, and relief is the pager
/// demoting, never a revocation.
fn lease(kind: ResourceKind, bytes: u64) -> LeaseRequest {
    LeaseRequest { consumer_id: BLOCKS_CONSUMER_ID.to_owned(), kind, bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned }
}

/// A working form's drive backing: pinned for the region's life like any region's lease, on its own consumer.
fn working(volume: crate::system_resources::volume::Volume, bytes: u64) -> LeaseRequest {
    LeaseRequest { consumer_id: WORKING_CONSUMER_ID.to_owned(), kind: ResourceKind::Disk(volume), bytes, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Pinned }
}

/// Close the working forms' service window on `daemon`'s board: each volume's floor becomes the most they held over
/// the window that closed and what they hold now, so a floor nobody needs any more is gone one window later.
pub fn close_working_window(daemon: &ResourceDaemon) {
    daemon.working_floor().close_window(daemon);
}

pub mod scratch;
pub mod working_floor;
pub use scratch::{scratches, NoScratch, Scratch};

/// Why the node's regions could not be reached.
#[derive(Debug, thiserror::Error)]
pub enum NoNode {
    #[error("this process has no resource board")]
    Board,
    #[error("the flash tier has no scratch: {0}")]
    Flash(NoScratch),
}

/// The node's regions for blocks' forms.
pub struct Topology {
    daemon: Arc<ResourceDaemon>,
    /// The tier host memory is on this node (`Unified` where the device shares it, else `Ram`).
    memory: TierKind,
    /// Where nameless scratch files are made, in placement order: each a volume the flash tier is, each its
    /// own disk axis on the board. Every directory exists (`scratch::made`): a region never maps into a
    /// directory nobody made (the M5, 2026-12-07: every span refused `NotFound`).
    flash: Vec<Scratch>,
}

impl Topology {
    /// The regions over `daemon`'s board, their scratch files made in the first of `flash` with room.
    pub fn new(daemon: Arc<ResourceDaemon>, memory: TierKind, flash: &[Scratch]) -> Self {
        Self { daemon, memory, flash: flash.to_vec() }
    }

    /// The node's regions on its one board, host memory counted as `memory`: the one way a part of the core reaches
    /// them (the engine's turn blocks, the camera's frame blocks).
    pub fn node(memory: TierKind) -> Result<Self, NoNode> {
        let daemon = ResourceDaemon::global().ok_or(NoNode::Board)?;
        Ok(Self::new(daemon, memory, scratch::scratches().map_err(NoNode::Flash)?))
    }

    /// Whether the board has room for `bytes` of `kind` now.
    fn room(&self, kind: ResourceKind, bytes: u64) -> bool {
        self.daemon.available_for(BLOCKS_CONSUMER_ID, kind) >= bytes
    }
}

impl Regions for Topology {
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        let wanted = bytes as u64;
        // the board can change between reading it and leasing: a lease refused here is the same refusal, its room gone
        let no_room = |tier: TierKind| move |_: super::lease::LeaseError| RegionRefusal::NoRoom { bytes, tier };
        // the backing on the first volume, in placement order, whose axis grants it
        let floor = self.daemon.working_floor();
        let Some((scratch, backing, counted)) = self.flash.iter().find_map(|scratch| {
            // The floor holds this request before it is asked for: a named file growing beside it reads the board
            // short of these bytes, so two claims on a volume's last bytes cannot both be told there is room.
            floor.asking(&self.daemon, scratch.volume, wanted);
            // refused between reading the board and leasing: that volume's room is gone, the next is asked
            let backing = self.daemon.acquire_guarded(&working(scratch.volume, wanted)).ok()?;
            // counted with the grant: a mapping that fails below drops both together
            Some((scratch, backing, floor.granted(&self.daemon, scratch.volume, wanted)))
        }) else {
            continuum_base::probe!(class = "blocks.region.no_flash", bytes = wanted, volumes = ?self.flash.iter().map(|s| s.volume).collect::<Vec<_>>(),
                "no volume the flash tier is on has room for a region's backing");
            return Err(RegionRefusal::NoRoom { bytes, tier: TierKind::Flash });
        };
        let memory_kind = memory_kind(self.memory);
        let memory = match self.room(memory_kind, wanted) {
            true => Some(self.daemon.acquire_guarded(&lease(memory_kind, wanted)).map_err(no_room(self.memory))?),
            false => None,
        };
        let tier = if memory.is_some() { self.memory } else { TierKind::Flash };
        Ok(Region::scratch(tier, &scratch.dir, bytes)?.claimed(Box::new(Leased { daemon: Arc::clone(&self.daemon), _backing: Some(backing), memory, bytes: wanted, _working: Some(counted) })))
    }

    fn create_named(&self, path: &std::path::Path, bytes: usize) -> Result<Region, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        let parent = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "a named block needs a parent directory"))?;
        let volume = crate::system_resources::volume::Volume::of(parent)?;
        // A sparse extension does not buy space. Both grants must exist before the first writable view.
        let wanted = bytes as u64;
        let backing = self.daemon.acquire_guarded(&lease(ResourceKind::Disk(volume), wanted))
            .map_err(|_| RegionRefusal::NoRoom { bytes, tier: TierKind::Flash })?;
        let memory = self.daemon.acquire_guarded(&lease(memory_kind(self.memory), wanted))
            .map_err(|_| RegionRefusal::NoRoom { bytes, tier: self.memory })?;
        let mapping = MappedRegion::create_new(path, bytes)?;
        Ok(Region::opened(self.memory, mapping).claimed(Box::new(Leased {
            daemon: Arc::clone(&self.daemon), _backing: Some(backing), memory: Some(memory), bytes: wanted, _working: None,
        })))
    }

    /// A mapping another holder made is resident from its first touch and has no scratch of ours to fall back to,
    /// so it is admitted only with its memory leased: refused, the mapping drops here and nothing stays mapped.
    fn opened(&self, mapping: MappedRegion) -> Result<Region, RegionRefusal> {
        let (bytes, kind) = (mapping.len(), memory_kind(self.memory));
        // the refusal is typed and its one caller reports it (`live.media_channel.rejected`): no second line here
        let memory = self.daemon.acquire_guarded(&lease(kind, bytes as u64)).map_err(|_| RegionRefusal::NoRoom { bytes, tier: self.memory })?;
        Ok(Region::opened(self.memory, mapping).claimed(Box::new(Leased { daemon: Arc::clone(&self.daemon), _backing: None, memory: Some(memory), bytes: bytes as u64, _working: None })))
    }

    /// Memory a device adapter allocates itself has no scratch to start on and nowhere to be demoted to: it is
    /// leased on this node's memory axis before the adapter allocates, or refused with nothing held.
    fn held(&self, bytes: usize) -> Result<Hold, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        // typed, and its caller (the device adapter's admission) reports it once with what it was for
        let memory = self.daemon.acquire_guarded(&lease(memory_kind(self.memory), bytes as u64)).map_err(|_| RegionRefusal::NoRoom { bytes, tier: self.memory })?;
        Ok(Hold::of(self.memory, bytes, memory))
    }

    /// A file its holder writes itself holds its bytes on that volume's disk axis, like a named region's backing, and
    /// no memory: the holder's mapping of it is charged where it is mapped.
    fn backed(&self, dir: &std::path::Path, bytes: usize) -> Result<Hold, RegionRefusal> {
        if bytes == 0 {
            return Err(RegionRefusal::Empty);
        }
        let volume = crate::system_resources::volume::Volume::of(dir)?;
        let backing = self.daemon.acquire_guarded(&lease(ResourceKind::Disk(volume), bytes as u64))
            .map_err(|_| RegionRefusal::NoRoom { bytes, tier: TierKind::Flash })?;
        Ok(Hold::of(TierKind::Flash, bytes, backing))
    }
}

pub mod relief;

#[cfg(test)]
mod tests;
