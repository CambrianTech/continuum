//! Where blocks' forms live on this node (UNIFIED-PAGING.md, "Given less at any tier, at any time"): each region a
//! block's home asks for is a lease on the one ledger, taken on the fastest host tier the live board has room on at
//! that moment (memory, else flash), and released when the region drops. Nothing is read at launch and kept: every
//! region reads the board as it is now, so a game that starts takes memory from the next region's choice, and one that
//! stops gives it back. Moving what already lives on a tier down and back up is the pager's; choosing where new forms
//! start is this.

use std::path::PathBuf;
use std::sync::Arc;

use continuum_blocks::{Claim, Placement, Region, RegionRefusal, Regions, TierKind};

use super::daemon::{LeaseGuard, ResourceDaemon};
use super::lease::{LeaseRequest, ReclaimPolicy, ResourceKind};

/// The consumer every blocks' region is leased to on the board.
pub const BLOCKS_CONSUMER_ID: &str = "blocks";

/// A region's leases, held by the region and released when it drops (after its memory is returned). A region is a
/// file mapping, so its backing can hold every byte on the drive wherever it is: that lease is held for its life
/// (Codex's review of 33c0c6503f). While it is resident it also holds memory; when a link moves it to flash the
/// memory lease goes, and when it comes back it is taken again, so the board counts it where it is.
struct Leased {
    daemon: Arc<ResourceDaemon>,
    /// Held only to be released when the region drops: the file's drive bytes, wherever the region is.
    _backing: LeaseGuard,
    memory: Option<LeaseGuard>,
    bytes: u64,
}

impl Claim for Leased {
    fn moved(&mut self, to: Placement) {
        match to {
            Placement::Paged | Placement::Resident(TierKind::Flash) => self.memory = None, // released as it goes
            Placement::Resident(tier @ (TierKind::Unified | TierKind::Ram | TierKind::Pinned | TierKind::Vram)) => {
                if self.memory.is_some() {
                    return;
                }
                let kind = memory_kind(tier);
                match self.daemon.acquire_guarded(&lease(kind, self.bytes)) {
                    Ok(memory) => self.memory = Some(memory),
                    // resident but not leased: counted by the scan as physical use, so never under-counted
                    Err(refused) => continuum_base::probe!(class = "blocks.region.memory_unleased", kind = ?kind, bytes = self.bytes, refused = ?refused, "a region came back to memory but its memory lease was refused"),
                }
            }
        }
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

/// The node's regions for blocks' forms.
pub struct Topology {
    daemon: Arc<ResourceDaemon>,
    /// The tier host memory is on this node (`Unified` where the device shares it, else `Ram`).
    memory: TierKind,
    /// Where nameless scratch files are made: the drive the flash tier is.
    flash: PathBuf,
}

impl Topology {
    pub fn new(daemon: Arc<ResourceDaemon>, memory: TierKind, flash: PathBuf) -> Self {
        Self { daemon, memory, flash }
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
        Ok(Region::scratch(tier, &self.flash, bytes)?.claimed(Box::new(Leased { daemon: Arc::clone(&self.daemon), _backing: backing, memory, bytes: wanted })))
    }
}

pub mod relief;

#[cfg(test)]
mod tests;
