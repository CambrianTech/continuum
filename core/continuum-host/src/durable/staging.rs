//! Placing a file durably inside a held directory: a staging file written before it is placed, the
//! lock beside a file, and a re-fence of a name another publisher made. Every step is relative to
//! one held `Dir` (the stage is created in the target's own directory and renamed there), so no
//! path is re-walked between staging and placement for a concurrent writer to redirect (Codex and
//! Cormac on #5651). The path functions below open that directory and delegate: one implementation.
//!
//! What differs by OS is how a placement is made durable (`os::sync_placed`): POSIX syncs the
//! directory; Windows flushes the placed file, which forces the NTFS log that holds the rename.

use std::fs::TryLockError;
use std::io::{self, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use cap_std::fs::{Dir, File, OpenOptions};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// What ends every staging file's name (`.{pid}-{n}.staging`).
const STAGING_SUFFIX: &str = ".staging";

/// Whether `name` is a staging file's: a save in flight, or one a crashed writer left. A reaper of
/// a directory a publisher writes into asks this, never the name's spelling.
pub fn is_staging_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| name.starts_with('.') && name.ends_with(STAGING_SUFFIX))
}

/// The sequence number the next staging file tries first (tests plant a crash's leftovers there).
#[cfg(test)]
pub(super) fn peek_seq() -> u64 {
    SEQ.load(Ordering::Relaxed)
}

/// A staging file in a held directory, exclusively created. Write into [`Staging::file`], then
/// place it in the same directory with [`Staging::publish_new`] or [`Staging::replace`]; dropped
/// unplaced, it is removed.
pub struct Staging {
    dir: Dir,
    name: String,
    file: File,
}

impl Staging {
    /// A new staging file in `dir`. A name left by a crashed writer is skipped, never refused: the
    /// sequence restarts in every process and a container's core is PID 1 every boot (Cormac on
    /// #5651); each attempt takes a fresh number, so the walk ends at the first free name.
    pub fn new(dir: &Dir) -> io::Result<Self> {
        Self::opened(dir, |dir, name| dir.open_with(name, OpenOptions::new().write(true).create_new(true)))
    }

    /// [`Self::new`] for a file whose creation is its owner's to say: `create` makes the new, exclusive file at
    /// the name it is given ([`crate::private_file`] creates it unreadable to others before a byte is written).
    pub(crate) fn opened(dir: &Dir, create: impl Fn(&Dir, &str) -> io::Result<File>) -> io::Result<Self> {
        let dir = dir.try_clone()?;
        loop {
            let name = format!(".{}-{}{STAGING_SUFFIX}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
            match create(&dir, &name) {
                Ok(file) => return Ok(Staging { dir, name, file }),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }

    /// A new staging file in the directory at `path` (opened and held for the placement).
    pub fn new_in(path: &Path) -> io::Result<Self> {
        Self::new(&Dir::open_ambient_dir(path, cap_std::ambient_authority())?)
    }

    /// The file to write the content into.
    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }

    /// Write `bytes` whole into the staging file.
    pub fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    /// Sync and move over `name` in the same directory, replacing what is there.
    pub fn replace(self, name: &Path) -> io::Result<()> {
        self.moved_over(name)?;
        super::os::sync_placed(&self.dir, name)
    }

    /// [`Self::replace`] without making the name durable: for [`super::Placing`], which fences the names of
    /// everything it placed at once.
    pub(super) fn replace_unfenced(self, name: &Path) -> io::Result<()> {
        self.moved_over(name)
    }

    fn moved_over(&self, name: &Path) -> io::Result<()> {
        self.file.sync_all()?;
        self.dir.rename(&self.name, &self.dir, name)
    }

    /// Sync and publish at `name` in the same directory: `AlreadyExists` if it is taken (a racing
    /// identical publisher calls [`fence_existing`] on it), never an overwrite.
    pub fn publish_new(self, name: &Path) -> io::Result<()> {
        self.file.sync_all()?;
        self.dir.hard_link(&self.name, &self.dir, name)?;
        injected_fence_failure()?;
        super::os::sync_placed(&self.dir, name)
        // The hard link leaves the staging name; dropping `self` removes it.
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        // After a rename the name is gone (NotFound); after a hard link or a failure it is removed
        // here. Drop cannot return an error: the failure that matters was already returned, and a
        // leftover staging file holds no reachable state (the next life skips its name).
        let _ = self.dir.remove_file(&self.name);
    }
}

/// Complete the durability fence of `name` in `dir`, a name another publisher created and may not
/// have synced yet, so a reader never trusts an unfenced name.
pub fn fence_existing(dir: &Dir, name: &Path) -> io::Result<()> {
    injected_fence_failure()?;
    dir.open_with(name, OpenOptions::new().read(true).write(true))?.sync_all()?;
    super::os::sync_placed(dir, name)
}

/// A fence a test made fail (`fault_injection`): the held-directory forms fail where the path forms
/// do, so a publisher's caller is tested against the same fault whichever form it uses.
fn injected_fence_failure() -> io::Result<()> {
    #[cfg(any(test, feature = "test-fixtures"))]
    if super::fault_injection::fence_fails() {
        return Err(io::Error::other("injected durability fence failure"));
    }
    Ok(())
}

/// An exclusive lock on a file, held until dropped. The lock file is created on first use and
/// never deleted (deleting a lock file races the next locker).
#[derive(Debug)]
pub struct Lock {
    file: Locked,
}

impl Lock {
    /// The locked file itself, for a holder whose lock is on the very file it reads and appends to: its lock and
    /// its bytes are then one thing, and no sibling lock file is left beside it.
    pub fn file(&self) -> &std::fs::File {
        &self.file
    }

    /// Another handle on this lock's open file description, as a child forked while it is held has until it execs.
    #[cfg(test)]
    pub(super) fn description(&self) -> io::Result<std::fs::File> {
        self.file.try_clone()
    }
}

/// A file this handle holds the exclusive lock on, let go by name when it is dropped. The OS holds a file lock on
/// the open file description, and closing a handle frees it only when no other handle on that description is left:
/// a process spawned on another thread while the lock was held carries a copy until it execs, so a holder that
/// dropped and at once locked again was refused by its own closed lock (the preserved store's `SecondWriter`,
/// card 18b9fe3f). Every lock this module's files take is one of these: the release is written once.
#[derive(Debug)]
pub(super) struct Locked(std::fs::File);

impl Locked {
    /// Take the lock on `file` without waiting: `None` while another description holds it.
    pub(super) fn try_hold(file: std::fs::File) -> io::Result<Option<Self>> {
        match file.try_lock() {
            Ok(()) => Ok(Some(Self(file))),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(error)) => Err(error),
        }
    }

    /// Take the lock on `file`, waiting for its holder.
    fn wait(file: std::fs::File) -> io::Result<Self> {
        file.lock()?;
        Ok(Self(file))
    }
}

impl std::ops::Deref for Locked {
    type Target = std::fs::File;

    fn deref(&self) -> &std::fs::File {
        &self.0
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        // refused by the OS, the release is the last close's, as it was before
        drop(self.0.unlock());
    }
}

/// Whether a lock may make the file it locks.
enum Standing {
    /// The file is made when it is not there.
    OrMade,
    /// The file must already stand: its absence is `None`.
    Only,
}

/// The one open every lock here takes: relative to the held directory, a regular file or refused, then held
/// exclusively. Only [`Standing::Only`] answers `None`, for a file that is not there.
fn lock_in(dir: &Dir, name: &Path, wait: bool, standing: Standing) -> io::Result<Option<Lock>> {
    let mut how = OpenOptions::new();
    how.read(true).write(true).truncate(false).create(matches!(standing, Standing::OrMade));
    let file = match (dir.open_with(name, &how), standing) {
        (Ok(file), _) => file,
        (Err(gone), Standing::Only) if gone.kind() == io::ErrorKind::NotFound => return Ok(None),
        (Err(other), _) => return Err(other),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("lock {} is not a regular file", name.display())));
    }
    let file = match wait {
        true => Locked::wait(file.into_std())?,
        false => Locked::try_hold(file.into_std())?.ok_or_else(|| io::Error::from(io::ErrorKind::WouldBlock))?,
    };
    Ok(Some(Lock { file }))
}

/// Lock `name` in `dir` exclusively, waiting for a holder when `wait`, else refusing with
/// `WouldBlock`.
pub fn lock(dir: &Dir, name: &Path, wait: bool) -> io::Result<Lock> {
    lock_in(dir, name, wait, Standing::OrMade)?.ok_or_else(|| io::Error::other("a lock that makes its file found none"))
}

/// Lock an existing lock file at `path` exclusively, without waiting and without ever creating it:
/// `None` when the file is gone, or is being deleted (Windows answers a file whose delete is pending
/// with access denied), so a caller reclaiming another holder's lock never resurrects one a racing
/// reclaimer just removed. `WouldBlock` when a live holder has it.
pub fn lock_existing(path: &Path) -> io::Result<Option<Lock>> {
    let file = match std::fs::OpenOptions::new().read(true).write(true).open(path) {
        Ok(file) => file,
        Err(gone) if matches!(gone.kind(), io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied) => return Ok(None),
        Err(other) => return Err(other),
    };
    match Locked::try_hold(file)? {
        Some(file) => Ok(Some(Lock { file })),
        None => Err(io::Error::from(io::ErrorKind::WouldBlock)),
    }
}

/// Lock the file standing at `path` exclusively, waiting for a holder, without ever creating it: `None` when
/// no file is there. For a writer that continues what another began: looking first and locking after would
/// let the file go, or be made anew, between the two, and [`lock_path`] would then create it. The same open as
/// every lock here: relative to its held directory, and a regular file or refused.
pub fn lock_standing(path: &Path) -> io::Result<Option<Lock>> {
    let (dir, name) = split(path)?;
    lock_in(&Dir::open_ambient_dir(dir, cap_std::ambient_authority())?, Path::new(name), true, Standing::Only)
}

/// Lock the file at `path` (its directory opened and held).
pub fn lock_path(path: &Path, wait: bool) -> io::Result<Lock> {
    let (dir, name) = split(path)?;
    lock(&Dir::open_ambient_dir(dir, cap_std::ambient_authority())?, Path::new(name), wait)
}

pub(super) fn split(path: &Path) -> io::Result<(&Path, &std::ffi::OsStr)> {
    match (path.parent(), path.file_name()) {
        (Some(dir), Some(name)) => Ok((if dir.as_os_str().is_empty() { Path::new(".") } else { dir }, name)),
        _ => Err(io::Error::new(io::ErrorKind::InvalidInput, format!("{} names no file in a directory", path.display()))),
    }
}
