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

mod held_open;
pub use held_open::keep_newest_beside;
mod placing;
pub use placing::Placing;
mod staging;
pub use staging::{fence_existing, is_staging_name, lock, lock_existing, lock_path, lock_standing, Lock, Staging};
mod partial;
pub use partial::{is_partial_name, sweep as sweep_partials, Extents, Identity as PartialIdentity, Partial, PartialError};

/// The bytes this name holds on the drive: its ALLOCATED length, not its logical one. A sparse KV is sized to her
/// whole window and written only where her rows reached — the M5's store measured 380.8 GB logical against
/// 110.4 GB allocated, 3.4x (Codex, 2027-01-01 02:20Z) — so relief must price what removal actually returns to
/// the volume. An OS this crate has not measured refuses here rather than guessing.
pub fn allocated_len(path: &Path) -> io::Result<u64> {
    os::allocated(path)
}

/// How many names link this file's contents. Removing one name of a file others still link frees no blocks, so a
/// caller is told zero for it and never believes bytes it cannot have back (card c80f527e, Codex 02:20Z).
pub fn link_count(path: &Path) -> io::Result<u64> {
    os::links(path)
}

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

/// A second name, `to`, for the file at `from`, durable, refusing (`AlreadyExists`) to replace one there. `from`
/// keeps its name: a file nobody writes is named by the stop before and the stop after at once, and either name's
/// removal leaves the other whole. Both names are on one volume.
pub fn link_new(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::hard_link(from, to)?;
    let linked = OpenOptions::new().read(true).write(true).open(to)?;
    fence(&linked, to)
}

/// Whether files in `dir` can be given a second name ([`link_new`]), as its filesystem answers: one small file of ours
/// is linked there and both names are removed. Asked once by whoever picks how to take files over by it; `dir` is the
/// caller's own, so the names are free. Which errors mean "this filesystem has no links" is each OS's to say.
pub fn links_files(dir: &Path) -> io::Result<bool> {
    let trial = tempfile::tempdir_in(dir)?;
    let (from, to) = (trial.path().join("from"), trial.path().join("to"));
    std::fs::write(&from, b"a link's trial")?;
    match std::fs::hard_link(&from, &to) {
        Ok(()) => Ok(true),
        Err(why) if os::links_unsupported(&why) => Ok(false),
        Err(why) => Err(why),
    }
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

/// The file at `from` as a new file at `to`, by READING its bytes in bounded pieces: staged beside `to`, synced and
/// published, never replacing one there (`AlreadyExists`). Never a clone: a file a device writes through a mapping
/// (a no-copy Metal buffer over an `mmap`) is whole to `read`, while an APFS clone of it taken after `MS_SYNC` carries
/// none of those bytes (the M5, 2026-12-18: 0 of 12,288,032 in every Metal arm, all of them by `pread`), and
/// `std::fs::copy` is a clone there. Returns the bytes copied.
pub fn copy_read_new(from: &Path, to: &Path) -> io::Result<u64> {
    use std::io::Read;
    let (dir, name) = staging::split(to)?;
    let mut staged = Staging::new_in(dir)?;
    let mut source = File::open(from)?;
    let mut piece = vec![0u8; COPY_PIECE]; // cold: one buffer per kept file, beside two fsyncs
    let mut copied = 0u64;
    loop {
        let read = match source.read(&mut piece) {
            Ok(0) => break,
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let part = piece.get(..read).ok_or_else(|| io::Error::other("a read returned more than its buffer"))?;
        staged.write_all(part)?;
        copied += read as u64;
    }
    staged.publish_new(Path::new(name))?;
    Ok(copied)
}

/// One read of [`copy_read_new`]: 1 MiB, a few hundred pages a call, so a 12 MB block is a dozen reads.
const COPY_PIECE: usize = 1 << 20;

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
