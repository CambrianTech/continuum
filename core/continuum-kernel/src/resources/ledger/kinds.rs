//! The axes the ledger accounts: host and device memory always, and a disk axis for each volume the
//! board has been told about (a capacity) or has granted on. Disk axes are per volume
//! ([`ResourceKind::Disk`]), so the set is the ledger's to say, never a constant list.

use std::collections::BTreeSet;

use super::super::lease::ResourceKind;
use super::ResourceLeaseLedger;

impl ResourceLeaseLedger {
    /// Every axis this ledger accounts, in kind order.
    pub fn kinds(&self) -> Vec<ResourceKind> {
        let mut kinds = BTreeSet::from([ResourceKind::Vram, ResourceKind::Ram]);
        kinds.extend(self.capacity.keys().copied());
        kinds.extend(self.leases.values().map(|held| held.meta.kind));
        kinds.into_iter().collect()
    }
}
