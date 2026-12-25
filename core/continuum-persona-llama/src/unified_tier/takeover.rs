//! How a restored mind takes over the KV file the last stop left: one adapter for each thing a filesystem can do, picked
//! once for this core's directory ([`on`]). A new way (a mark of the rows a core has changed, for NTFS) is a new adapter.

use std::fmt::Debug;
use std::io;
use std::path::{Path, PathBuf};

/// One way to take over a file. A restore opens it, maps and verifies it, then keeps it; a refused restore drops what
/// was opened, and the file at `kept` is where the manifest names it.
pub(in crate::unified_tier) trait Takeover: Debug + Sync {
    /// The file she is mapped over while her record is checked.
    fn open(&self, kept: &Path, live: &Path) -> io::Result<KvFile>;
    /// Her restore is verified: from here `file` is this core's, at `live`.
    fn keep(&self, file: &mut KvFile, live: &Path) -> io::Result<()>;
}

/// The adapter for files in `dir`.
pub(in crate::unified_tier) fn on(dir: &Path) -> io::Result<&'static dyn Takeover> {
    Ok(if continuum_host::cow_clone::clones_files(dir)? { &Clones } else { &Moves })
}

/// She runs on a copy-on-write clone, and what the stop left stays as it was until the next stop's manifest replaces it:
/// a core that dies loses only what came after that stop (the M5, 2026-12-17 14:17Z: five minds' files, moved by the core
/// before and 51.7 GB in all, went with its directory, and ~892k tokens were prefilled again).
#[derive(Debug)]
pub(super) struct Clones;

impl Takeover for Clones {
    fn open(&self, kept: &Path, live: &Path) -> io::Result<KvFile> {
        continuum_host::cow_clone::clone_file(kept, live)?;
        Ok(KvFile::ours(live.to_path_buf()))
    }

    fn keep(&self, _file: &mut KvFile, _live: &Path) -> io::Result<()> {
        Ok(()) // the clone was this core's from the start
    }
}

/// Her one copy moves: mapped where the stop left it, then one durable rename before any byte of it can change. From
/// there a core that dies takes it along, and she starts cold.
#[derive(Debug)]
pub(super) struct Moves;

impl Takeover for Moves {
    fn open(&self, kept: &Path, _live: &Path) -> io::Result<KvFile> {
        Ok(KvFile { path: kept.to_path_buf(), ours: false })
    }

    fn keep(&self, file: &mut KvFile, live: &Path) -> io::Result<()> {
        file.move_to(live)?;
        file.ours = true;
        Ok(())
    }
}

/// A mind's KV file. `ours` while it holds only this run's KV, and then it goes with her; what a stop left is the next
/// start's and is never removed here.
#[derive(Debug)]
pub(in crate::unified_tier) struct KvFile {
    path: PathBuf,
    ours: bool,
}

impl KvFile {
    pub(in crate::unified_tier) fn ours(path: PathBuf) -> Self {
        Self { path, ours: true }
    }

    pub(in crate::unified_tier) fn path(&self) -> &Path {
        &self.path
    }

    fn move_to(&mut self, to: &Path) -> io::Result<()> {
        continuum_host::durable::replace(&self.path, to)?;
        self.path = to.to_path_buf();
        Ok(())
    }

    /// No longer this core's to remove: something still maps it, so it stays where it is.
    pub(in crate::unified_tier) fn disown(&mut self) {
        self.ours = false;
    }

    /// Synced, then the next start's, at `to`. The caller has dropped its mapping.
    pub(in crate::unified_tier) fn hand_over(&mut self, to: &Path) -> io::Result<()> {
        continuum_host::durable::fence_path(&self.path)?;
        self.move_to(to)?;
        self.ours = false;
        Ok(())
    }
}

impl Drop for KvFile {
    fn drop(&mut self) {
        if !self.ours {
            return;
        }
        if let Err(why) = std::fs::remove_file(&self.path) {
            continuum_base::probe!(class = "persona.kv_home.not_removed", path = %self.path.display(), why = %why, "a mind's KV file was not removed");
        }
    }
}
