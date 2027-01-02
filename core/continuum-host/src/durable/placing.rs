//! Several files placed in one directory whose names become durable together.
//!
//! [`super::write_replace`] makes each name durable as it is placed: on POSIX, a sync of the directory for every
//! file. A publisher that writes many files and then one manifest naming them needs those names durable before the
//! manifest, not one at a time (a stop's kept points on the M5, 2027-01-01: a header and a companion record a
//! point, each synced and then its directory synced, 7.5 s for 461 points). Here each file's bytes are still synced
//! as it is placed, and the names are fenced once, by [`Placing::fence`].
//!
//! What fencing names costs is the OS's to say (`os::sync_names`): one sync of the directory on POSIX; on Windows
//! each placed file flushed, as [`super::staging`] does for one.

use std::io;
use std::path::{Path, PathBuf};

use cap_std::fs::{Dir, OpenOptions};

use super::staging::Staging;

/// Names placed in one directory and not yet durable. Nothing may name them (a manifest, a record) before
/// [`Self::fence`] returns `Ok`: dropped unfenced, the files exist and a crash may leave any of them unnamed.
#[must_use = "the names placed are durable only once `fence` returns Ok"]
#[derive(Debug)]
pub struct Placing {
    root: PathBuf,
    dir: Dir,
    names: Vec<PathBuf>,
}

impl Placing {
    /// A placement into the directory at `root`, held open for it.
    pub fn in_dir(root: &Path) -> io::Result<Self> {
        let dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
        Ok(Self { root: root.to_path_buf(), dir, names: Vec::new() }) // cold: one directory path, once per placement
    }

    /// Where `name` is, for a writer that takes a path.
    pub fn path(&self, name: &Path) -> PathBuf {
        self.root.join(name)
    }

    /// `bytes` as the whole file at `name`, replacing what is there: staged beside it, synced and renamed, as
    /// [`super::write_replace`] does. Its name is durable with the rest.
    pub fn write_replace(&mut self, name: &Path, bytes: &[u8]) -> io::Result<()> {
        let mut staged = Staging::new(&self.dir)?;
        staged.write_all(bytes)?;
        staged.replace_unfenced(name)?;
        self.placed(name);
        Ok(())
    }

    /// A file another writer left at `name` (one that takes a path and writes it whole): its bytes are synced now,
    /// its name with the rest.
    pub fn written(&mut self, name: &Path) -> io::Result<()> {
        self.dir.open_with(name, OpenOptions::new().read(true).write(true))?.sync_all()?;
        self.placed(name);
        Ok(())
    }

    fn placed(&mut self, name: &Path) {
        self.names.push(name.to_path_buf()); // cold: a file name, beside that file's sync
    }

    /// Every name placed is durable when this returns `Ok`. With nothing placed there is nothing to sync.
    pub fn fence(self) -> io::Result<()> {
        if self.names.is_empty() {
            return Ok(());
        }
        #[cfg(any(test, feature = "test-fixtures"))]
        if super::fault_injection::fence_fails() {
            return Err(io::Error::other("injected durability fence failure"));
        }
        super::os::sync_names(&self.dir, &self.names)
    }
}
