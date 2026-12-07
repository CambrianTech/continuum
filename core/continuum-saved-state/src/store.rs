//! The store for every file kind: one directory, one envelope file per key, every write under the
//! key's lock and numbered by generation, each crossing to disk through the kind's medium (plain,
//! or sealed under her key). Its one in-memory copy holds the envelope's own bytes.

use crate::envelope::{Read, Stamp};
use crate::kind::{legacy_file_name, Encoded, Key, Medium, OwnedFile, Rebuildable, SavedState, Sealed, Unencodable};
use crate::kind::Retention;
use crate::loaded::{CorruptCause, Loaded};
use crate::memory::{File, Judged, Slot};
use continuum_base::time::EpochMs;
use sha2::{Digest, Sha256};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// What a save wrote: the generation it placed and the digest of exactly those bytes, so a reader
/// can tell this write from any other (never a bare "saved").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub generation: u64,
    /// SHA-256 of the placed file, lowercase hex.
    pub digest: String,
}

/// Why a save did not land. The store keeps no handle, so the next save tries afresh.
#[derive(Debug)]
pub enum SaveError {
    /// No directory to save in (no continuum home).
    Unrooted,
    /// Another writer placed a newer generation since this one read: the write is refused, and
    /// the caller reads again and reapplies its change.
    StaleGeneration { read: u64, found: u64 },
    /// The value, its key or its contract did not encode.
    Encode(Unencodable),
    /// Its medium could not place it (a seal that failed).
    Medium(crate::kind::SealError),
    /// The directory, the lock or the atomic placement failed.
    Io(std::io::Error),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Unrooted => f.write_str("no continuum home: nothing can be saved"),
            SaveError::StaleGeneration { read, found } => write!(f, "read at generation {read}, but generation {found} was saved since"),
            SaveError::Encode(e) => write!(f, "the value did not encode: {e}"),
            SaveError::Medium(e) => write!(f, "the value could not be placed: {e}"),
            SaveError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for SaveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SaveError::Unrooted | SaveError::StaleGeneration { .. } => None,
            SaveError::Encode(e) => Some(e),
            SaveError::Medium(e) => Some(e),
            SaveError::Io(e) => Some(e),
        }
    }
}

impl From<SaveError> for std::io::Error {
    fn from(e: SaveError) -> Self {
        match e {
            SaveError::Io(e) => e,
            // The whole save error rides as the io error's typed source, never its text.
            other => std::io::Error::other(other),
        }
    }
}

/// Where one kind's files live, and the trunk's save and load for it.
pub struct Store<K: SavedState> {
    dir: Option<PathBuf>,
    /// How its files cross to disk.
    medium: K::Medium,
    /// Saves failed in a row: reported on each failure and on the recovery, never a latch.
    failures: AtomicU32,
    kind: PhantomData<fn() -> K>,
}

impl<K: SavedState<Medium = OwnedFile>> Store<K> {
    /// The kind's files in `dir`; `None` when there is no continuum home to root them in (every
    /// load is then `Unrooted` and every save refuses).
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { dir, medium: OwnedFile, failures: AtomicU32::new(0), kind: PhantomData }
    }

    pub fn at(dir: PathBuf) -> Self {
        Self::new(Some(dir))
    }
}

impl<K: SavedState<Medium = Sealed>> Store<K> {
    /// A sealed kind's files in `dir`, each sealed under `medium`'s key and bound to it.
    pub fn sealed(dir: Option<PathBuf>, medium: Sealed) -> Self {
        Self { dir, medium, failures: AtomicU32::new(0), kind: PhantomData }
    }
}

impl<K: SavedState> Store<K> {

    /// The file `key` lives in.
    pub fn path(&self, key: &K::Key) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(key.file_name(K::KIND)))
    }

    /// MIGRATION, ONE RELEASE (card bf0574a4): the JSON file `key` lived in before the binary
    /// envelope, read when its binary file is absent and removed once the binary file is placed.
    fn legacy_path(&self, key: &K::Key) -> Option<PathBuf> {
        self.dir.as_ref().map(|dir| dir.join(legacy_file_name(key, K::KIND)))
    }

    /// The verdict on what is saved under `key`, judged against the `live` contract.
    pub fn load(&self, key: &K::Key, live: &K::Contract) -> Loaded<Arc<K::Value>> {
        self.load_at_generation(key, live).0
    }

    /// The verdict and the generation on disk (0: nothing of this kind there), for a caller that
    /// changes what it read and saves it back with [`Store::save_over`]. The disk is read once per
    /// key in a process's life and the verdict is probed when it changes (`crate::memory`), never
    /// on every load.
    pub fn load_at_generation(&self, key: &K::Key, live: &K::Contract) -> (Loaded<Arc<K::Value>>, u64) {
        let path = self.path(key);
        let slot = crate::memory::slot(K::KIND, path.clone());
        let mut held = slot.lock();
        let (loaded, mut generation) = match path.as_deref() {
            None => (Loaded::Unrooted, 0),
            Some(path) => judge::<K>(&mut held, &Judging { path, legacy: self.legacy_path(key), key, live, medium: &self.medium }),
        };
        held.report(K::KIND, path.as_deref(), &loaded, generation);
        // An upgraded value is written in the current format at once, so a kind that saves rarely (a
        // pin, written only when an operator pins) finishes its migration on its first load, not at
        // a save that may never come. A failed write is probed and the next load upgrades again.
        if let Loaded::Upgraded { value, .. } = &loaded {
            match self.place(key, live, value, Some(0)) {
                Ok((saved, bytes)) => {
                    held.placed(File::Bytes(bytes));
                    generation = saved.generation;
                }
                Err(error) => {
                    held.forget();
                    continuum_base::probe!(class = "state.save.failed", kind = K::KIND, path = ?path, %error, "an upgraded value was not rewritten; the next load upgrades it again");
                }
            }
        }
        (loaded, generation)
    }

    /// Save `value` under `key`, valid under `contract`, as the next generation whatever is on
    /// disk: for a writer that owns the whole value (a measured curve).
    pub fn save(&self, key: &K::Key, contract: &K::Contract, value: &K::Value) -> Result<Saved, SaveError> {
        self.reported(key, self.placed(key, contract, value, None))
    }

    /// Save a value changed from what was read at generation `read`; refused with
    /// [`SaveError::StaleGeneration`] if another writer saved since, so a read-modify-write never
    /// erases a change it did not see.
    pub fn save_over(&self, key: &K::Key, contract: &K::Contract, value: &K::Value, read: u64) -> Result<Saved, SaveError> {
        self.reported(key, self.placed(key, contract, value, Some(read)))
    }

    /// [`Store::place`] under the key's slot: the copy becomes what was placed, or is forgotten
    /// when the placement failed, so the next load reads whatever the disk holds.
    fn placed(&self, key: &K::Key, contract: &K::Contract, value: &K::Value, read: Option<u64>) -> Result<Saved, SaveError> {
        let slot = crate::memory::slot(K::KIND, self.path(key));
        let mut held = slot.lock();
        match self.place(key, contract, value, read) {
            Ok((saved, bytes)) => {
                held.placed(File::Bytes(bytes));
                Ok(saved)
            }
            Err(error) => {
                held.forget();
                Err(error)
            }
        }
    }

    fn reported(&self, key: &K::Key, placed: Result<Saved, SaveError>) -> Result<Saved, SaveError> {
        let path = self.path(key);
        match &placed {
            Ok(saved) => {
                let failed = self.failures.swap(0, Ordering::Relaxed);
                if failed > 0 {
                    continuum_base::probe!(class = "state.save.recovered", kind = K::KIND, path = ?path, generation = saved.generation, after = u64::from(failed), "saved state writes again");
                }
            }
            Err(error) => {
                let in_a_row = self.failures.fetch_add(1, Ordering::Relaxed).saturating_add(1);
                continuum_base::probe!(class = "state.save.failed", kind = K::KIND, path = ?path, in_a_row = u64::from(in_a_row), %error, "saved state not written; the next save tries again");
            }
        }
        placed
    }

    /// Write the next generation under the key's file lock: the receipt and the bytes placed.
    fn place(&self, key: &K::Key, contract: &K::Contract, value: &K::Value, read: Option<u64>) -> Result<(Saved, Vec<u8>), SaveError> {
        let (Some(dir), Some(path)) = (self.dir.as_deref(), self.path(key)) else { return Err(SaveError::Unrooted) };
        std::fs::create_dir_all(dir).map_err(SaveError::Io)?;
        let _writer = continuum_host::durable::lock_path(&dir.join(format!(".{}.lock", key.file_name(K::KIND))), true).map_err(SaveError::Io)?;
        let on_disk = match std::fs::read(&path) {
            Ok(placed) => match self.medium.from_disk(placed) {
                Ok(bytes) => crate::envelope::generation_of(&bytes),
                // a file this medium cannot open is replaced: its generation is unknown, so it is 0
                Err(_) => 0,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => 0,
            Err(e) => return Err(SaveError::Io(e)),
        };
        if let Some(read) = read.filter(|read| *read != on_disk) {
            return Err(SaveError::StaleGeneration { read, found: on_disk });
        }
        let generation = on_disk.saturating_add(1);
        let stamp = Stamp { generation, saved_at_ms: EpochMs::now().millis(), build: crate::provenance::build() };
        let bytes = crate::envelope::encode::<K>(key, contract, value, &stamp).map_err(SaveError::Encode)?;
        let placed = self.medium.to_disk(&bytes).map_err(SaveError::Medium)?;
        continuum_host::durable::write_replace(&path, &placed).map_err(SaveError::Io)?;
        self.remove_legacy(key)?;
        // the receipt names exactly the bytes placed on disk
        let digest = Sha256::digest(&placed).iter().map(|b| format!("{b:02x}")).collect();
        Ok((Saved { generation, digest }, bytes))
    }

    /// MIGRATION, ONE RELEASE (card bf0574a4): the JSON file is gone once the binary one is placed
    /// or the key removed, so a later life never reads it again.
    fn remove_legacy(&self, key: &K::Key) -> Result<(), SaveError> {
        let Some(legacy) = self.legacy_path(key) else { return Ok(()) };
        match std::fs::remove_file(&legacy) {
            Ok(()) => {
                continuum_base::probe!(class = "state.migrated", kind = K::KIND, path = %legacy.display(), "the JSON file from before the binary envelope is replaced");
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SaveError::Io(e)),
        }
    }

    /// Remove what is saved under `key` (an unpin). Nothing saved is not an error.
    pub fn remove(&self, key: &K::Key) -> Result<(), SaveError> {
        let Some(path) = self.path(key) else { return Err(SaveError::Unrooted) };
        let slot = crate::memory::slot(K::KIND, Some(path.clone()));
        let mut held = slot.lock();
        if let Err(error) = self.remove_legacy(key) {
            held.forget();
            return Err(error);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                held.placed(File::Missing);
                continuum_base::probe!(class = "state.removed", kind = K::KIND, path = %path.display(), "saved state removed");
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                held.placed(File::Missing);
                Ok(())
            }
            Err(e) => {
                held.forget();
                continuum_base::probe!(class = "state.save.failed", kind = K::KIND, path = %path.display(), error = %e, "saved state not removed");
                Err(SaveError::Io(e))
            }
        }
    }

    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// How many times this life read `key`'s file from disk, and probed its verdict.
    #[cfg(test)]
    pub(crate) fn reads_and_probes(&self, key: &K::Key) -> (u64, u64) {
        let slot = crate::memory::slot(K::KIND, self.path(key));
        let held = slot.lock();
        (held.disk_reads, held.probes)
    }
}

/// What a verdict is judged on: `key`'s file at `path` (or, absent, its JSON file from before the
/// binary envelope at `legacy`), under the `live` contract, opened by `medium`.
struct Judging<'a, K: SavedState> {
    path: &'a Path,
    legacy: Option<PathBuf>,
    key: &'a K::Key,
    live: &'a K::Contract,
    medium: &'a K::Medium,
}

/// What reading one file found; `None` for an absent file.
fn read_file<M: Medium>(path: &Path, medium: &M) -> Result<Option<Vec<u8>>, CorruptCause> {
    match std::fs::read(path) {
        Ok(placed) => medium.from_disk(placed).map(Some).map_err(|_| CorruptCause::Unopened),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(CorruptCause::Unreadable(e.kind())),
    }
}

/// The verdict on `key`'s file under `live`, from the slot's copy when it has one: the disk is read
/// only when this life has not read or placed the file, and the verdict (the body decoded once, held
/// as one `Arc`) is reused while the live contract's bytes are the same (an aged kind's age moves,
/// so it is judged on each load).
fn judge<K: SavedState>(slot: &mut Slot, judging: &Judging<'_, K>) -> (Loaded<Arc<K::Value>>, u64) {
    let Judging { path, legacy, key, live, medium } = judging;
    let mut live_bytes = Vec::new();
    if live.encode(&mut live_bytes).is_err() {
        return (Loaded::Corrupt { cause: CorruptCause::Undecodable }, 0);
    }
    let aged = matches!(K::RETENTION, Retention::Aged { .. });
    let reused = slot
        .judged
        .as_ref()
        .filter(|judged| !aged && judged.live == live_bytes)
        .and_then(|judged| judged.verdict.downcast_ref::<(Loaded<Arc<K::Value>>, u64)>())
        .cloned();
    if let Some(verdict) = reused {
        slot.hit();
        return verdict;
    }
    match slot.file {
        Some(_) => slot.hit(),
        None => {
            slot.disk_reads = slot.disk_reads.saturating_add(1);
            let found = match read_file(path, *medium) {
                Ok(None) => match legacy.as_deref() {
                    Some(legacy) => read_file(legacy, *medium),
                    None => Ok(None),
                },
                other => other,
            };
            slot.file = match found {
                Ok(Some(bytes)) => Some(File::Bytes(bytes)),
                Ok(None) => Some(File::Missing),
                // not copied: a file that cannot be read or opened is read again by the next load
                Err(cause) => return (Loaded::Corrupt { cause }, 0),
            };
        }
    }
    let verdict = match &slot.file {
        Some(File::Bytes(bytes)) => match crate::envelope::read(bytes) {
            Read::Binary(header) => (crate::envelope::verdict::<K>(&header, key, live, EpochMs::now().millis()), header.generation),
            Read::Foreign => (crate::envelope::legacy::verdict::<K>(bytes, key, live), 0),
            Read::Torn => (Loaded::Corrupt { cause: CorruptCause::Torn }, 0),
        },
        Some(File::Missing) | None => (Loaded::Absent, 0),
    };
    let (loaded, generation) = verdict;
    let generation = match loaded {
        Loaded::Corrupt { cause: CorruptCause::OtherKind } | Loaded::Older { .. } | Loaded::Upgraded { .. } => 0,
        _ => generation,
    };
    let verdict = (loaded.map(Arc::new), generation);
    if matches!(verdict.0, Loaded::Corrupt { .. } | Loaded::Newer { .. } | Loaded::Older { .. }) {
        // not this build's file: never copied, so an operator's repair (removing a torn file, a
        // rollback's newer one) is read by the next load, not the next restart
        slot.file = None;
        return verdict;
    }
    if !aged {
        slot.judged = Some(Judged { live: live_bytes, verdict: Box::new(verdict.clone()) });
    }
    verdict
}

impl<K: Rebuildable> Store<K> {
    /// The saved value, or an empty one the owner measures again: anything but `Matched` (already
    /// probed with what was found) starts from nothing, never from defaults read as measured.
    pub fn load_rebuildable(&self, key: &K::Key, live: &K::Contract) -> Arc<K::Value> {
        self.rebuildable_at_generation(key, live).0
    }

    /// [`Store::load_rebuildable`] with the generation on disk, for a read-modify-write that saves
    /// back with [`Store::save_over`].
    pub fn rebuildable_at_generation(&self, key: &K::Key, live: &K::Contract) -> (Arc<K::Value>, u64) {
        let (loaded, generation) = self.load_at_generation(key, live);
        match loaded.matched() {
            Ok(value) => (value, generation),
            Err(_found_and_probed) => (Arc::new(K::Value::default()), generation),
        }
    }

    /// Save a value that can be measured again: a failure is probed by [`Store::save`] and the next
    /// save tries afresh, so the measuring caller has nothing to do with it.
    pub fn save_rebuildable(&self, key: &K::Key, contract: &K::Contract, value: &K::Value) {
        match self.save(key, contract, value) {
            Ok(_) => {}
            Err(_probed_and_retried_on_the_next_save) => {}
        }
    }
}

/// A handle to the same files; the copy counts its own failures.
impl<K: SavedState> Clone for Store<K> {
    fn clone(&self) -> Self {
        Self { dir: self.dir.clone(), medium: self.medium.clone(), failures: AtomicU32::new(0), kind: PhantomData }
    }
}

impl<K: SavedState> std::fmt::Debug for Store<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store").field("kind", &K::KIND).field("dir", &self.dir).finish()
    }
}
