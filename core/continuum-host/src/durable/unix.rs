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

/// APFS `clonefile`: the new name shares every block with `from`.
#[cfg(target_vendor = "apple")]
pub(super) fn clone_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    // SAFETY: both are NUL-terminated paths that outlive the call; flags 0 follows no special behaviour.
    match unsafe { libc::clonefile(from.as_ptr(), to.as_ptr(), 0) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

/// A reflink (`FICLONE`, btrfs and XFS): the new file shares every block with `from`; a filesystem without one
/// refuses (`EOPNOTSUPP`/`EXDEV`/`EINVAL`) and the empty file made for it is removed.
#[cfg(any(target_os = "linux", target_os = "android"))]
pub(super) fn clone_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let source = File::open(from)?;
    let target = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // SAFETY: both descriptors are open for the call; FICLONE reads only the source descriptor's number.
    if unsafe { libc::ioctl(target.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } == 0 {
        return Ok(());
    }
    let refused = io::Error::last_os_error();
    drop(target);
    std::fs::remove_file(to)?;
    Err(match refused.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::EXDEV | libc::EINVAL) => io::Error::new(io::ErrorKind::Unsupported, format!("this filesystem has no clones: {refused}")),
        _ => refused,
    })
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
pub(super) fn clone_new(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "this host has no file clone call"))
}

#[cfg(target_vendor = "apple")]
fn c_path(path: &Path) -> io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("{} holds a NUL byte", path.display())))
}
