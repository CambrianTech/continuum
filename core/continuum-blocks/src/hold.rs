//! [`Hold`]: a claim on a tier's memory for bytes a device adapter allocates itself (a discrete device's
//! upload of a frame, a submission's workspace, pinned staging). It carries no host bytes and no address: the
//! adapter owns the allocation, the hold owns its place on the one grant owner (SHARED-RESOURCES.md). Taken
//! BEFORE the device allocates and dropped AFTER the device has freed, so the board never counts memory as
//! free that a device still holds. Nothing can demote it: it is outside the pager, and its only relief is
//! its holder letting go.

use crate::TierKind;

/// A claim of `bytes` on `tier`, released when it drops. Shared by wrapping it (`Arc<Hold>`): the claim
/// goes back when the last holder does.
pub struct Hold {
    tier: TierKind,
    bytes: usize,
    /// What the grant owner gave: dropped with the hold, which is what releases it.
    _claim: Box<dyn std::any::Any + Send + Sync>,
}

impl Hold {
    /// A hold of `bytes` on `tier` that keeps `claim` until it drops.
    pub fn of(tier: TierKind, bytes: usize, claim: impl std::any::Any + Send + Sync) -> Self {
        Self { tier, bytes, _claim: Box::new(claim) }
    }

    pub fn tier(&self) -> TierKind {
        self.tier
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }
}

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hold").field("tier", &self.tier).field("bytes", &self.bytes).finish_non_exhaustive()
    }
}
