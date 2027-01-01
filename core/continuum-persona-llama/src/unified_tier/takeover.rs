//! How a restored mind takes over the files the last stop left: one adapter for each thing a filesystem can do, picked
//! once for this core's directory ([`on`]). Whatever the adapter, what a stop published stays whole, under the name its
//! manifest gives it, until the next stop's manifest is published: a core that dies at any point after taking over
//! loses only what came after that stop (UNIFIED-PAGING.md, "A stop hands the next start her points").

use std::fmt::Debug;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use continuum_blocks::{Hold, MappedRegion, Regions};

/// What the core will do with a file it takes over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::unified_tier) enum Use {
    /// The engine writes it through its mapping (a mind's KV file, `len` bytes mapped).
    Written { len: usize },
    /// Forms a stop recorded, read where they lie and never written (a slab of kept points, sealed by its owner when
    /// the file it is given is [`KvFile::published`]).
    Read,
}

/// Why a file was not taken over. What the stop left is where its manifest names it, untouched.
#[derive(Debug, thiserror::Error)]
pub(in crate::unified_tier) enum TakeoverRefusal {
    /// The drive has no room for this core's own copy. She is not taken over now; a later ask may be granted.
    #[error("no room on the drive for a copy of the {bytes} bytes her file holds")]
    NoGrant { bytes: u64 },
    /// The drive gives a file no second name, so the next stop could not name a file read in place for its own
    /// generation: refused here, before anything of hers views it, instead of lost at that stop.
    #[error("this drive gives a file no second name: a file read where the stop left it could not cross the next stop")]
    NoLinks,
    #[error(transparent)]
    File(#[from] io::Error),
}

/// One way to take over a file: `kept` is what the stop left, `live` a name in this core's own directory.
pub(in crate::unified_tier) trait Takeover: Debug + Send + Sync {
    fn open(&self, kept: &Path, live: &Path, to: Use) -> Result<KvFile, TakeoverRefusal>;
}

/// The adapter for files in `dir`: clones where the filesystem makes them, and otherwise a copy of what is written
/// under a drive grant from `regions`.
pub(in crate::unified_tier) fn on(dir: &Path, regions: Arc<dyn Regions>) -> io::Result<Arc<dyn Takeover>> {
    Ok(if continuum_host::cow_clone::clones_files(dir)? { Arc::new(Clones) } else { Arc::new(Granted { regions, links: continuum_host::durable::links_files(dir)? }) })
}

/// She runs on a copy-on-write clone of every file (the M5, 2026-12-17 14:17Z: five minds' files, moved by the core
/// before and 51.7 GB in all, went with its directory, and ~892k tokens were prefilled again).
#[derive(Debug)]
pub(in crate::unified_tier) struct Clones;

impl Takeover for Clones {
    fn open(&self, kept: &Path, live: &Path, _to: Use) -> Result<KvFile, TakeoverRefusal> {
        continuum_host::cow_clone::clone_file(kept, live)?;
        Ok(KvFile::ours(live.to_path_buf()))
    }
}

/// Where no clone can be made (NTFS, ext4). A file the engine writes is copied, its written ranges only, into this
/// core's directory under a grant for those bytes on the one authority, asked before the first byte: refused, nothing
/// is copied and the stop's file is not opened. A file that is only read is mapped where it lies and copied nowhere.
/// This replaces the move both kinds of file used to make, after which a core that died took her last generation
/// along (Codex on #6797, 2027-01-01).
pub(in crate::unified_tier) struct Granted {
    pub(in crate::unified_tier) regions: Arc<dyn Regions>,
    /// Whether this drive gives a file a second name (`durable::links_files`, asked once): how a file read in place
    /// is named by the next stop.
    pub(in crate::unified_tier) links: bool,
}

impl Debug for Granted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Granted")
    }
}

impl Takeover for Granted {
    fn open(&self, kept: &Path, live: &Path, to: Use) -> Result<KvFile, TakeoverRefusal> {
        let Use::Written { len } = to else {
            return if self.links { Ok(KvFile { path: kept.to_path_buf(), whose: Whose::Published, copied: None, _grant: None }) } else { Err(TakeoverRefusal::NoLinks) };
        };
        let bytes = MappedRegion::written_bytes(kept, len)?;
        let dir = live.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a live file needs its directory"))?;
        // nothing written on the drive has nothing to grant: the copy is one empty sparse file
        let grant = match usize::try_from(bytes) {
            Ok(0) => None,
            Ok(wanted) => Some(self.regions.backed(dir, wanted).map_err(|_| TakeoverRefusal::NoGrant { bytes })?),
            Err(_) => return Err(TakeoverRefusal::NoGrant { bytes }),
        };
        let began = std::time::Instant::now();
        // a copy that stops part way (a drive that filled despite the grant) removes what it made, and the grant
        // drops with this error
        let bytes = MappedRegion::copy_written(kept, live, len)?;
        Ok(KvFile { path: live.to_path_buf(), whose: Whose::Ours, copied: Some(KvCopied { bytes, took: began.elapsed() }), _grant: grant })
    }
}

/// Whose a file is, which decides what becomes of it.
#[derive(Debug)]
enum Whose {
    /// This run's alone, and it goes with her.
    Ours,
    /// This run's, and something still maps it: it stays where it is (reclaimed with the instance's directory).
    Mapped,
    /// What a stop published, read where it lies: never written and never removed here. The next stop names it
    /// again by a link, and the sweep that follows a published manifest removes the older name.
    Published,
    /// Handed to the next start under the name its manifest will give it.
    Next,
}

/// A file of a mind's: her KV, or a slab of her kept points.
#[derive(Debug)]
pub(in crate::unified_tier) struct KvFile {
    path: PathBuf,
    whose: Whose,
    copied: Option<KvCopied>,
    /// A copy's claim on the drive, held while the copy is this run's file and returned when it leaves for the next
    /// start (the generation's bytes are the drive's own from then) or is removed.
    _grant: Option<Hold>,
}

/// What taking a stop's KV file over cost where the filesystem makes no clones: the bytes written to this core's own
/// copy and how long the copy took. A value for whoever restored her to report with her restore, not a log line here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KvCopied {
    pub bytes: u64,
    pub took: std::time::Duration,
}

impl KvFile {
    pub(in crate::unified_tier) fn ours(path: PathBuf) -> Self {
        Self { path, whose: Whose::Ours, copied: None, _grant: None }
    }

    /// What the copy that made this file cost; `None` for a clone, a file of this run's own, or one read in place.
    pub(in crate::unified_tier) fn copied(&self) -> Option<KvCopied> {
        self.copied
    }

    pub(in crate::unified_tier) fn path(&self) -> &Path {
        &self.path
    }

    /// Whether this is a file a stop published, mapped where it lies: its holder writes nothing to it.
    pub(in crate::unified_tier) fn published(&self) -> bool {
        matches!(self.whose, Whose::Published)
    }

    /// No longer this core's to remove: something still maps it, so it stays where it is.
    pub(in crate::unified_tier) fn disown(&mut self) {
        if matches!(self.whose, Whose::Ours) {
            self.whose = Whose::Mapped;
        }
    }

    /// The next start's, at `to`. The caller has dropped its mapping. This core's own file is synced and moved there
    /// by one durable rename, and its grant goes back: a generation's files are the store's. A published file is
    /// given `to` as a second name and keeps the one the last manifest knows, so a stop that dies before its own
    /// manifest leaves the last generation whole.
    pub(in crate::unified_tier) fn hand_over(&mut self, to: &Path) -> io::Result<()> {
        if self.published() {
            return continuum_host::durable::link_new(&self.path, to);
        }
        continuum_host::durable::fence_path(&self.path)?;
        continuum_host::durable::replace(&self.path, to)?;
        self.path = to.to_path_buf();
        self.whose = Whose::Next;
        self._grant = None;
        Ok(())
    }
}

impl Drop for KvFile {
    fn drop(&mut self) {
        if !matches!(self.whose, Whose::Ours) {
            return;
        }
        if let Err(why) = std::fs::remove_file(&self.path) {
            continuum_base::probe!(class = "persona.kv_home.not_removed", path = %self.path.display(), why = %why, "a mind's KV file was not removed");
        }
    }
}
