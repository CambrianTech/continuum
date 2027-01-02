//! POSIX: a rename is durable once its directory is synced.

use std::fs::File;
use std::io;
use std::path::Path;

pub(super) fn move_onto(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// A hard link is an atomic create-if-absent on one filesystem; a rename would overwrite an
/// existing content address in a publisher race.
pub(super) fn create_new(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::hard_link(from, to)
}

pub(super) fn sync_entries(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

pub(super) fn held_by_another_process(_: &io::Error) -> bool {
    false
}

/// A name placed in a held directory survives power loss once the directory itself is synced.
/// The held handle cannot be synced on Linux (cap-std holds directories `O_PATH`, which `fsync`
/// refuses with EBADF; macOS has no `O_PATH`, so only Linux CI showed it), so the directory is
/// opened for reading through the held handle itself and that descriptor is synced.
pub(super) fn sync_placed(dir: &cap_std::fs::Dir, _name: &Path) -> io::Result<()> {
    dir.open_with(".", cap_std::fs::OpenOptions::new().read(true))?.sync_all()
}

/// The allocated length of a file: its blocks as the drive holds them. `st_blocks` counts 512-byte units on
/// every Unix this runs on (APFS included), even where the filesystem's block size differs, so a sparse KV
/// reports its holes as what they cost — nothing (card c80f527e, Codex 02:20Z: 3.4x apart on the M5's store).
pub(super) fn allocated(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    Ok(meta.blocks().saturating_mul(512))
}

/// How many names link this file's contents: a name another link still holds frees no blocks when removed.
pub(super) fn links(path: &Path) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path)?;
    u64::try_from(meta.nlink()).map_err(|_| io::Error::other("a link count past u64"))
}

/// Every name placed in `dir` is an entry of it: one sync of the directory holds them all.
pub(super) fn sync_names(dir: &cap_std::fs::Dir, _names: &[std::path::PathBuf]) -> io::Result<()> {
    dir.open_with(".", cap_std::fs::OpenOptions::new().read(true))?.sync_all()
}

/// A filesystem with no hard links answers `link` with ENOTSUP (exFAT on macOS) or EPERM (vfat on Linux, per link(2):
/// "the filesystem containing oldpath and newpath does not support the creation of hard links"). From the manual
/// pages, not measured on such a volume here. The trial's own file was just written in the same directory, so EPERM
/// is not a missing write permission.
pub(super) fn links_unsupported(why: &io::Error) -> bool {
    matches!(why.kind(), io::ErrorKind::Unsupported | io::ErrorKind::PermissionDenied)
}
