//! Where the flash tier's nameless scratch files are made on this node: one directory per volume a
//! region may be backed on, each its own `Disk` axis on the board (UNIFIED-PAGING.md, "Drives are cache
//! levels"). Read once and shared: the board's disk axes (`DiskCapacitySource`, one per scratch) and the
//! regions that make the files (`Topology`) must name the same volumes, so neither resolves its own.
//!
//! The volumes, in placement order:
//! - the volume holding the continuum home (`<home>/cache/blocks`), where every scratch lived before;
//! - the drive inventory's cold drive (`drives::DriveRole::Cold`: the largest non-system drive with
//!   proven separate capacity, never an APFS sibling of the system volume), `<mount>/continuum/blocks`.
//!
//! A scratch directory holds no bytes a cleaner could find: each region's file (`Region::scratch`) is
//! `tempfile::tempfile_in`, unlinked as it is made on Unix and delete-on-close on Windows, so its bytes are
//! counted only by the region's disk lease on that volume's axis and go back to the drive when the region drops or the process ends. That is why no `TrackedDir`
//! row or eviction class names these directories: there is nothing in them to walk or drain.
//!
//! Ranking volumes by their measured rate (each move a sample) replaces this order when the pager's
//! moves publish their rates (UNIFIED-PAGING.md "Tiers and topology"; Fable, follow-up to F1).

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::system_resources::drives::{detect_drives, DriveRole};
use crate::system_resources::volume::Volume;

/// One volume's scratch directory.
#[derive(Debug, Clone)]
pub struct Scratch {
    pub volume: Volume,
    pub dir: PathBuf,
}

/// Why the node has no scratch at all: its home's volume could not be made or read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the flash scratch on the continuum home's volume: {0:?}")]
pub struct NoScratch(pub std::io::ErrorKind);

static SCRATCHES: OnceLock<Result<Vec<Scratch>, NoScratch>> = OnceLock::new();

/// This node's scratch directories in placement order, the home's first. Made on first call.
pub fn scratches() -> Result<&'static [Scratch], NoScratch> {
    match SCRATCHES.get_or_init(detect) {
        Ok(scratches) => Ok(scratches),
        Err(refused) => Err(*refused),
    }
}

fn detect() -> Result<Vec<Scratch>, NoScratch> {
    let home = made(crate::paths::continuum_root().join("cache").join("blocks")).map_err(|error| NoScratch(error.kind()))?;
    let mut scratches = vec![home];
    for drive in detect_drives().into_iter().filter(|drive| drive.role == DriveRole::Cold) {
        match made(drive.mount.join("continuum").join("blocks")) {
            Ok(scratch) if scratches.iter().all(|known| known.volume != scratch.volume) => scratches.push(scratch),
            Ok(_) => {} // the home's own volume, already first
            Err(error) => {
                continuum_base::probe!(class = "blocks.scratch.unwritable", mount = %drive.mount.display(), error = %error,
                    "the cold drive takes no scratch: regions stay on the home's volume");
            }
        }
    }
    continuum_base::probe!(class = "blocks.scratch.volumes", volumes = scratches.len(), dirs = ?scratches.iter().map(|s| &s.dir).collect::<Vec<_>>(),
        "the volumes a region may be backed on, in placement order");
    Ok(scratches)
}

/// Whether a region of `bytes` would find its backing now: some scratch volume's disk axis has room for it on
/// `daemon`'s board. The same test `Topology::region` places by, read by a turn parked on a region's `NoRoom`
/// to know when to try again.
pub(super) fn flash_room(daemon: &super::super::daemon::ResourceDaemon, consumer: &str, bytes: u64) -> bool {
    match scratches() {
        Ok(scratches) => scratches.iter().any(|scratch| {
            daemon.available_for(consumer, super::super::lease::ResourceKind::Disk(scratch.volume)) >= bytes
        }),
        Err(_) => false, // no scratch volume at all: no room will come
    }
}

/// `dir`, made, with the volume it is on.
fn made(dir: PathBuf) -> std::io::Result<Scratch> {
    std::fs::create_dir_all(&dir)?;
    Ok(Scratch { volume: Volume::of(&dir)?, dir })
}

#[cfg(test)]
impl Scratch {
    /// A scratch at `dir` (a test's temp directory), on its own volume.
    pub(crate) fn of_test_dir(dir: &std::path::Path) -> Self {
        match made(dir.to_path_buf()) {
            Ok(scratch) => scratch,
            Err(error) => panic!("test: its scratch dir {}: {error}", dir.display()),
        }
    }

    /// A scratch at `dir` counted on `volume`'s axis (a test's stand-in for another drive).
    pub(crate) fn on(volume: Volume, dir: &std::path::Path) -> Self {
        Self { volume, dir: Self::of_test_dir(dir).dir }
    }
}
