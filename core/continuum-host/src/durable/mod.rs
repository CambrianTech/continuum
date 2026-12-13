//! Durable placement: a file placed here survives a crash or power loss whole, or the call fails.
//! Every write-then-rename in the core goes through `replace` (a mutable file) or `publish_new`
//! (an immutable, content-addressed one); a caller never renames and syncs by hand.
//!
//! What differs by OS, and only that, is in `os`: how a name is moved or created durably (POSIX
//! renames and then syncs the directory; Windows moves with MOVEFILE_WRITE_THROUGH, which "does not
//! return until the file is actually moved on the disk", and has no directory sync), and which
//! errors mean "another process holds this file".

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

#[cfg(any(test, feature = "test-fixtures"))]
pub mod fault_injection;

mod staging;
pub use staging::{fence_existing, is_staging_name, lock, lock_existing, lock_path, Lock, Staging};

#[cfg(test)]
mod tests;

/// How many times a move refused because another process holds the file is asked again, and the
/// first wait (doubling). A floor: a scanner releases a file it just saw in milliseconds, and the
/// waits sum to ~1.6 s, so a holder that keeps it longer is reported, not waited on. Measured on
/// the 5090 2026-10-10 15:28Z (job 00431d4d): a footprint store's single rename failed with os
/// error 32 and the measured graph it carried was lost.
const IN_USE_RETRIES: u32 = 6;
const IN_USE_FIRST_WAIT: Duration = Duration::from_millis(25);

/// Moves `from` onto `to`, replacing `to` if it exists, so the move survives power loss. `from` is
/// a file the caller wrote and synced (or a directory it filled).
pub fn replace(from: &Path, to: &Path) -> io::Result<()> {
    let mut wait = IN_USE_FIRST_WAIT;
    let mut attempt = 0;
    loop {
        match os::move_onto(from, to) {
            Ok(()) => break,
            Err(e) if attempt < IN_USE_RETRIES && os::held_by_another_process(&e) => {
                std::thread::sleep(wait);
                wait *= 2;
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
    os::sync_entries(parent(to)?)
}

/// Publishes a synced staging file at an immutable address, refusing (`AlreadyExists`) to replace
/// an object already there. On failure the caller removes any staging file left; a visible
/// destination may exist without a completed fence, so a reader of an existing one calls `fence`.
pub fn publish_new(from: &Path, to: &Path) -> io::Result<()> {
    os::create_new(from, to)?;
    let published = OpenOptions::new().read(true).write(true).open(to)?;
    fence(&published, to)
}

/// Completes the durability fence of the opened file at `path`: its contents and its name. A
/// visible name alone is not a durable receipt: a competing publisher may have created it but not
/// yet fenced it. `file` must be writable (Windows flushes through the handle).
pub fn fence(file: &File, path: &Path) -> io::Result<()> {
    #[cfg(any(test, feature = "test-fixtures"))]
    if fault_injection::fence_fails() {
        return Err(io::Error::other("injected durability fence failure"));
    }
    file.sync_all()?;
    os::sync_entries(parent(path)?)
}

/// Place a copy-on-write clone of the file `from` at the new name `to`, never replacing one already there
/// (`AlreadyExists`), and make it durable. The clone shares every block with `from` until either is written, so it
/// costs metadata, not a copy of the bytes. `Unsupported` where the filesystem has no clones: the caller names that,
/// never copies in its place. `from` holds what is on disk: a mapping's dirty pages are flushed into it first.
pub fn clone_new(from: &Path, to: &Path) -> io::Result<()> {
    os::clone_new(from, to)?;
    fence_path(to)
}

/// Write `bytes` as the whole file at `path`, replacing what is there: staged beside it, synced,
/// renamed into place, so a reader sees the old file or the new one and never a torn write.
pub fn write_replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (dir, name) = staging::split(path)?;
    let mut staged = Staging::new_in(dir)?;
    staged.write_all(bytes)?;
    staged.replace(Path::new(name))
}

/// Write `bytes` as a new file at `path`, never replacing one already there (`AlreadyExists`):
/// staged beside it, synced and published, so an interrupted write never occupies the name. A
/// caller that finds the name taken by an identical publisher calls [`fence_path`] on it.
pub fn write_new(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let (dir, name) = staging::split(path)?;
    let mut staged = Staging::new_in(dir)?;
    staged.write_all(bytes)?;
    staged.publish_new(Path::new(name))
}

/// [`write_replace`] for a file whose shape belongs to someone else (a workspace file a tool
/// edits): the bytes land on a symlink's target, never over the link, and the replacement keeps
/// the old file's permissions, so editing an executable script or a linked file changes only its
/// bytes. Still staged, synced and renamed: a crash leaves the old file or the new, never torn.
pub fn write_replace_keeping(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let target = match std::fs::canonicalize(path) {
        Ok(real) => real,
        Err(e) if e.kind() == io::ErrorKind::NotFound => path.to_path_buf(),
        Err(e) => return Err(e),
    };
    let (dir, name) = staging::split(&target)?;
    let mut staged = Staging::new_in(dir)?;
    staged.write_all(bytes)?;
    match std::fs::metadata(&target) {
        Ok(old) => staged.file().set_permissions(cap_std::fs::Permissions::from_std(old.permissions()))?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    staged.replace(Path::new(name))
}

/// Makes a directory's name durable, with every ancestor's: a child's sync does not persist its own
/// entry in its parent, so each directory from `path` up has its entries synced. Covers the first
/// use of a tree and a `create_dir_all` a crash interrupted, without guessing which levels it made.
pub fn fence_directory_chain(path: &Path) -> io::Result<()> {
    for directory in path.ancestors().filter(|d| !d.as_os_str().is_empty()) {
        os::sync_entries(directory)?;
    }
    Ok(())
}

/// Completes the durability fence of the existing file at `path`: reopened writable (Windows
/// flushes through the handle, and refuses a read-only handle's flush), then [`fence`].
pub fn fence_path(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    fence(&file, path)
}

fn parent(path: &Path) -> io::Result<&Path> {
    path.parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, format!("{} has no parent directory", path.display())))
}
