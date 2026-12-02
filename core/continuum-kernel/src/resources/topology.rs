//! Where blocks' forms live on this node (UNIFIED-PAGING.md, "Given less at any tier, at any time"): each region a
//! block's home asks for is a lease on the one ledger, taken on the fastest host tier the live board has room on at
//! that moment (memory, else flash), and released when the region drops. Nothing is read at launch and kept: every
//! region reads the board as it is now, so a game that starts takes memory from the next region's choice, and one that
//! stops gives it back. Moving what already lives on a tier down and back up is the pager's; choosing where new forms
//! start is this.

use std::path::PathBuf;
use std::sync::Arc;

use continuum_blocks::{Claim, Region, RegionRefusal, Regions, TierKind};

use super::daemon::{LeaseGuard, ResourceDaemon};
use super::lease::{LeaseRequest, ReclaimPolicy, ResourceKind};

/// The consumer every blocks' region is leased to on the board.
pub const BLOCKS_CONSUMER_ID: &str = "blocks";

/// A region's lease, held by the region and released when it drops (after its memory is returned): the guard is
/// held only for its drop.
struct Leased {
    _lease: LeaseGuard,
}

impl Claim for Leased {}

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

    /// The fastest tier with room for `bytes` on the board now, and the ledger kind it is leased as.
    fn tier_for(&self, bytes: u64) -> Option<(TierKind, ResourceKind)> {
        [(self.memory, ResourceKind::Ram), (TierKind::Flash, ResourceKind::Disk)]
            .into_iter()
            .find(|(_, kind)| self.daemon.available_for(BLOCKS_CONSUMER_ID, *kind) >= bytes)
    }
}

impl Regions for Topology {
    fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
        let wanted = bytes as u64;
        let (tier, kind) = self.tier_for(wanted).ok_or(RegionRefusal::OutOfMemory { bytes })?;
        let request = LeaseRequest {
            consumer_id: BLOCKS_CONSUMER_ID.to_owned(),
            kind,
            bytes: wanted,
            ttl_ms: u64::MAX, // held for the region's life; the guard releases it when the region drops
            reclaim_policy: ReclaimPolicy::Pinned, // relief is the pager demoting, never a revocation
        };
        // the board can change between reading it and leasing: a refusal here is the same refusal, read again later
        let guard = self.daemon.acquire_guarded(&request).map_err(|_refused| RegionRefusal::OutOfMemory { bytes })?;
        continuum_base::probe!(class = "blocks.region.leased", tier = ?tier, kind = ?kind, bytes = wanted, "a home's region leased on the board");
        Ok(Region::scratch(tier, &self.flash, bytes)?.claimed(Box::new(Leased { _lease: guard })))
    }
}

#[cfg(test)]
mod tests;
