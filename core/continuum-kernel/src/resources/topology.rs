//! Where blocks' forms live on this node (UNIFIED-PAGING.md, "Given less at any tier, at any time"): each region a
//! block's home asks for is a lease on the one ledger, taken on the fastest host tier the live board has room on at
//! that moment (memory, else flash), and released when the region drops. Nothing is read at launch and kept: every
//! region reads the board as it is now, so a game that starts takes memory from the next region's choice, and one that
//! stops gives it back. Moving what already lives on a tier down and back up is the pager's; choosing where new forms
//! start is this.

use std::path::PathBuf;
use std::sync::Arc;

use continuum_blocks::{Claim, ClaimRefused, Claims, Placement, Region, RegionRefusal, Regions, TierKind};
use continuum_host::file_identity::FileIdentity;

use super::daemon::{LeaseGuard, ResourceDaemon};
use super::lease::{LeaseRequest, ReclaimPolicy, ResourceKind};

/// The consumer every blocks' region is leased to on the board.
pub const BLOCKS_CONSUMER_ID: &str = "blocks";

/// A region's leases, held by the region and released when it drops (after its memory is returned). A region is a
/// file mapping, so its backing can hold every byte on the drive wherever it is: that lease is held for its life
/// (Codex's review of 33c0c6503f). While it is resident it also holds memory: reserved before a link brings it
/// back (refused, it stays on flash), released when a link takes it to flash, so the board counts it where it is.
struct Leased {
    daemon: Arc<ResourceDaemon>,
    /// Held only to be released when the region drops: the file's drive bytes, wherever the region is.
    _backing: LeaseGuard,
    memory: Option<LeaseGuard>,
    bytes: u64,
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

/// A holder's claim on a file a region maps, on the ledger by the file's identity for the region's life: what the walk
/// measures resident of the file is the holder's (`ledger/mappings.rs`). It reserves nothing on a move: what it holds
/// follows what is resident, wherever the pages are.
struct Mapping {
    daemon: Arc<ResourceDaemon>,
    file: FileIdentity,
}

impl Claim for Mapping {
    fn reserve(&mut self, _to: Placement) -> Result<(), ClaimRefused> {
        Ok(())
    }
    fn moved(&mut self, _to: Placement) {}
    fn unreserved(&mut self, _to: Placement) {}
}

impl Drop for Mapping {
    fn drop(&mut self) {
        self.daemon.release_mapping(self.file);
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

/// Where the flash tier's nameless scratch files are made on this node: the one place, read by the regions that make
/// them and by the board's disk axis that counts their drive (`DiskCapacitySource`).
pub fn flash_dir() -> PathBuf {
    crate::paths::continuum_root().join("cache").join("blocks")
}

/// The node's regions for blocks' forms.
pub struct Topology {
    daemon: Arc<ResourceDaemon>,
    /// The tier host memory is on this node (`Unified` where the device shares it, else `Ram`).
    memory: TierKind,
    /// Where nameless scratch files are made: the drive the flash tier is.
    flash: PathBuf,
}

impl Topology {
    /// The regions over `daemon`'s board, their scratch files made in `flash`, which exists from here on: a
    /// region never maps into a directory nobody made (the M5, 2026-12-07: every span refused `NotFound`).
    pub fn new(daemon: Arc<ResourceDaemon>, memory: TierKind, flash: PathBuf) -> std::io::Result<Self> {
        std::fs::create_dir_all(&flash)?;
        Ok(Self { daemon, memory, flash })
    }

    /// Whether the board has room for `bytes` of `kind` now.
    fn room(&self, kind: ResourceKind, bytes: u64) -> bool {
        self.daemon.available_for(BLOCKS_CONSUMER_ID, kind) >= bytes
    }
}

impl Regions for Topology {
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        let wanted = bytes as u64;
        let refused = |_why| RegionRefusal::OutOfMemory { bytes };
        // the board can change between reading it and leasing: a refusal here is the same refusal, read again later
        if !self.room(ResourceKind::Disk, wanted) {
            return Err(RegionRefusal::OutOfMemory { bytes });
        }
        let backing = self.daemon.acquire_guarded(&lease(ResourceKind::Disk, wanted)).map_err(refused)?;
        let memory_kind = memory_kind(self.memory);
        let memory = match self.room(memory_kind, wanted) {
            true => Some(self.daemon.acquire_guarded(&lease(memory_kind, wanted)).map_err(refused)?),
            false => None,
        };
        let tier = if memory.is_some() { self.memory } else { TierKind::Flash };
        continuum_base::probe!(class = "blocks.region.leased", tier = ?tier, bytes = wanted, "a home's region leased on the board: its backing, and memory if it has room");
        Region::scratch(tier, &self.flash, bytes, Box::new(Leased { daemon: Arc::clone(&self.daemon), _backing: backing, memory, bytes: wanted }))
    }
}

/// The node's board as the files a holder maps are claimed on it (`continuum_blocks::Claims`).
pub struct MappedClaims {
    daemon: Arc<ResourceDaemon>,
}

impl MappedClaims {
    pub fn new(daemon: Arc<ResourceDaemon>) -> Self {
        Self { daemon }
    }
}

impl Claims for MappedClaims {
    fn mapping(&self, file: FileIdentity, holder: &str) -> Box<dyn Claim> {
        self.daemon.claim_mapping(file, holder);
        Box::new(Mapping { daemon: Arc::clone(&self.daemon), file })
    }
}

pub mod relief;

#[cfg(test)]
mod tests;
