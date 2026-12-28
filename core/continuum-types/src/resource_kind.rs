//! What a machine hands out: device memory, host memory, and each of its drives.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::volume::Volume;

/// The physical resource axes one machine (or one container) hands out: device memory, host memory, and
/// disk on each volume. Ports/handles can join later; these are the axes the authority must account for
/// first (the ones that OOM or ENOSPC a node).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/resources/ResourceKind.ts"
)]
pub enum ResourceKind {
    /// GPU memory. On UMA (Apple Silicon) this overlaps `Ram` physically; the
    /// authority's scan layer is responsible for not double-counting.
    Vram,
    /// System RAM (resident set the consumer holds).
    Ram,
    /// On-disk footprint on one volume (model weights, caches, spill): each drive is its own axis, so a
    /// full system drive refuses only what must live on it (the 5090, 2026-12-14: C: past its line
    /// refused every region 1,238 times while D: had 7.9 TB free).
    Disk(Volume),
}

impl ResourceKind {
    pub fn label(self) -> &'static str {
        match self {
            ResourceKind::Vram => "vram",
            ResourceKind::Ram => "ram",
            ResourceKind::Disk(_) => "disk",
        }
    }

    /// The axis's name, unique on this node: a disk axis carries its volume.
    pub fn name(self) -> String {
        match self {
            ResourceKind::Disk(volume) => format!("disk-{volume}"),
            ResourceKind::Vram | ResourceKind::Ram => self.label().to_owned(),
        }
    }
}
