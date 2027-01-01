//! A volume's identity: the one typed handle every per-drive fact is keyed by (the board's `Disk` axis
//! for that drive, the flash tier's scratch on it). It is the id the OS itself gives the volume (`dev`;
//! the volume serial on Windows, `continuum_host::file_identity`), so it is `Copy`, needs no table, and
//! two paths on one drive name one volume. Where it is mounted is the drive inventory's fact
//! (`DriveInfo::volume`), read there, never kept here.

use std::path::Path;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// One volume of this node, by the OS's id for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/resources/Volume.ts")]
pub struct Volume(#[ts(type = "number")] u64);

impl std::fmt::Display for Volume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:x}", self.0)
    }
}

impl Volume {
    /// The volume `path` is on (a mount root, or anything beneath one).
    pub fn of(path: &Path) -> std::io::Result<Self> {
        continuum_host::file_identity::volume_of(path).map(Self)
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl Volume {
    /// The volume the system temp directory is on: where every test's temp dir and scratch is.
    /// A volume no drive has: a test's second axis on the one real disk it has.
    pub fn fake(id: u64) -> Self {
        Self(id)
    }

    pub fn temp() -> Self {
        match Self::of(&std::env::temp_dir()) {
            Ok(volume) => volume,
            Err(error) => panic!("test: the temp dir's volume: {error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a directory and a path beneath it read as two volumes (one drive counted on two
    // board axes).
    #[test]
    fn a_directory_and_its_contents_are_one_volume() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        assert_eq!(Volume::of(dir.path()).unwrap(), Volume::of(&inner).unwrap());
    }
}
