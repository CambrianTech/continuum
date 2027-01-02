//! Windows: a move with MOVEFILE_WRITE_THROUGH is durable when it returns; a directory cannot be
//! opened as a file to sync, and needs no sync once every entry in it was placed that way.

use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};

pub(super) fn move_onto(from: &Path, to: &Path) -> io::Result<()> {
    move_write_through(from, to, MOVEFILE_REPLACE_EXISTING)
}

pub(super) fn create_new(from: &Path, to: &Path) -> io::Result<()> {
    move_write_through(from, to, 0)
}

pub(super) fn sync_entries(_: &Path) -> io::Result<()> {
    Ok(())
}

/// Sharing violation (32) or access denied (5): usually a scanner reading a file just written.
pub(super) fn held_by_another_process(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(32) | Some(5))
}

fn move_write_through(from: &Path, to: &Path, flags: u32) -> io::Result<()> {
    let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (from_w, to_w) = (wide(from), wide(to));
    // SAFETY: both buffers are NUL-terminated UTF-16 that outlive the synchronous call; the flags
    // are documented constants; no pointer escapes the call.
    if unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), MOVEFILE_WRITE_THROUGH | flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// A directory cannot be opened as a file to sync, so this flushes the placed file. That is the
/// contract here, and no more: a handle-relative rename has no `MOVEFILE_WRITE_THROUGH`, and that
/// flushing the file also commits the rename's directory entry across power loss is NOT verified
/// (no receipt exists; Codex on #5651). The path API (`replace`, `publish_new`) keeps the
/// write-through move. Windows CI runs these fixtures; it cannot cut power.
pub(super) fn sync_placed(dir: &cap_std::fs::Dir, name: &Path) -> io::Result<()> {
    dir.open_with(name, cap_std::fs::OpenOptions::new().read(true).write(true))?.sync_all()
}

/// Refused, not guessed (the private_file precedent of card c3ac06d8): NTFS sparse accounting needs a machine to
/// verify against, and a wrong number here is bytes relief believes it freed and never gets back. Cold-KV
/// retirement does nothing on Windows until this is written and measured there.
pub(super) fn allocated(_: &Path) -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "allocated length is not measured on this OS yet"))
}

/// As above: the link count of a file is not measured on this OS yet, so no caller can know whether removing its
/// name frees blocks. Refused rather than guessed.
pub(super) fn links(_: &Path) -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "link count is not measured on this OS yet"))
}

/// No directory can be synced here, so each placed file is flushed, under the same contract and the same limit
/// as [`sync_placed`].
pub(super) fn sync_names(dir: &cap_std::fs::Dir, names: &[std::path::PathBuf]) -> io::Result<()> {
    names.iter().try_for_each(|name| sync_placed(dir, name))
}

/// A filesystem with no hard links (FAT, exFAT) answers `CreateHardLinkW` with ERROR_INVALID_FUNCTION (1) or
/// ERROR_NOT_SUPPORTED (50, which the standard library names `Unsupported`). From Microsoft's documentation of
/// CreateHardLinkW ("supported only on NTFS"), not measured on such a volume here.
pub(super) fn links_unsupported(why: &io::Error) -> bool {
    why.kind() == io::ErrorKind::Unsupported || why.raw_os_error() == Some(1)
}
