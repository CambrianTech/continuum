//! A partial: a file being fetched in pieces that outlives the process fetching it. A [`Staging`]
//! file is removed when dropped, so a fetch killed at 30 of 35 GB starts over; a partial keeps its
//! name, so the next life fetches only what is missing.
//!
//! - **Identity is the content.** A partial is named for the sha256 and length it was opened for, so
//!   a new revision of the same file is another partial and never resumes the old bytes.
//! - **Coverage is what was fenced.** The file is sized whole at open and written at offsets, so its
//!   length says nothing. A range counts only after [`Partial::fence`] synced the bytes and then
//!   recorded the range beside them ([`Extents`]); bytes written and not fenced are fetched again.
//! - **Verified before it has a name.** [`Partial::publish`] reads the whole file back, and only a
//!   file whose sha256 is the identity's is placed. One that is not is forgotten.
//! - **A live partial is never swept.** The writer holds a lock on the file; [`sweep`] removes the
//!   partials nobody holds and nobody wants.
//!
//! [`Staging`]: super::Staging

use std::fs::{File, TryLockError};
use std::io;
use std::ops::Range;
use std::path::Path;

use cap_std::fs::{Dir, OpenOptions};
use sha2::{Digest, Sha256};

mod extents;
pub use extents::Extents;

#[cfg(test)]
mod tests;

const DATA_SUFFIX: &str = ".partial";
const EXTENTS_SUFFIX: &str = ".extents";
/// Held while a partial's name is bound to a locked handle or removed, so no writer is ever left
/// holding a file the sweeper just unlinked. Never deleted (deleting a lock file races its next locker).
const DIRECTORY_LOCK: &str = ".partials.lock";
const HEX: &[u8; 16] = b"0123456789abcdef";

/// What a partial will be when whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub sha256: [u8; 32],
    pub length: u64,
}

impl Identity {
    /// `.{sha256 hex}-{length}{suffix}`: a file name is the one place the identity is text.
    fn name(&self, suffix: &str) -> String {
        let mut name = String::with_capacity(1 + 64 + 1 + 20 + suffix.len());
        name.push('.');
        for byte in self.sha256 {
            name.push(char::from(HEX[usize::from(byte >> 4)]));
            name.push(char::from(HEX[usize::from(byte & 0xf)]));
        }
        name.push('-');
        name.push_str(&self.length.to_string());
        name.push_str(suffix);
        name
    }

    fn of_name(name: &str) -> Option<Self> {
        let stem = name.strip_prefix('.')?;
        let stem = stem.strip_suffix(DATA_SUFFIX).or_else(|| stem.strip_suffix(EXTENTS_SUFFIX))?;
        let (hex, length) = stem.split_once('-')?;
        if hex.len() != 64 || !hex.is_ascii() {
            return None;
        }
        let mut sha256 = [0u8; 32];
        for (byte, pair) in sha256.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Identity { sha256, length: length.parse().ok()? })
    }
}

/// Whether `name` is a partial's file or its coverage block. A reaper of a directory fetches land
/// in asks this (and leaves the removal to [`sweep`]), never the name's spelling.
pub fn is_partial_name(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| Identity::of_name(name).is_some())
}

#[derive(Debug, thiserror::Error)]
pub enum PartialError {
    #[error("partial: {0}")]
    Io(#[from] io::Error),
    #[error("another writer holds this partial")]
    Held,
    #[error("bytes {start}..{end} are not inside the file's {length} bytes")]
    OutOfBounds { start: u64, end: u64, length: u64 },
    #[error("{missing} bytes are not fenced yet")]
    Incomplete { missing: u64 },
    #[error("the finished file's sha256 is not the one it was opened for; it was forgotten")]
    DigestMismatch,
}

/// A partial held by this writer, in a held directory.
#[derive(Debug)]
pub struct Partial {
    dir: Dir,
    identity: Identity,
    file: File,
    fenced: Extents,
}

impl Partial {
    /// The partial for `identity` in `dir`: the one an earlier life left, with the coverage it
    /// fenced, or a new one covering nothing. [`PartialError::Held`] while another writer has it.
    pub fn open(dir: &Dir, identity: Identity) -> Result<Self, PartialError> {
        let dir = dir.try_clone()?;
        let _directory = super::lock(&dir, Path::new(DIRECTORY_LOCK), true)?;
        let file = dir
            .open_with(identity.name(DATA_SUFFIX), OpenOptions::new().read(true).write(true).create(true).truncate(false))?
            .into_std();
        hold(&file)?.ok_or(PartialError::Held)?;
        if file.metadata()?.len() != identity.length {
            file.set_len(identity.length)?;
        }
        let fenced = Extents::read(&dir, Path::new(&identity.name(EXTENTS_SUFFIX)), &identity)?;
        Ok(Partial { dir, identity, file, fenced })
    }

    pub fn identity(&self) -> Identity {
        self.identity
    }

    /// What is still to fetch, in order.
    pub fn missing(&self) -> Vec<Range<u64>> {
        self.fenced.missing(self.identity.length)
    }

    /// Write `bytes` at `offset`. No cursor is consulted, so writers of disjoint ranges run at
    /// once. The bytes do not count until [`Partial::fence`] is given their range.
    pub fn write_at(&self, offset: u64, bytes: &[u8]) -> Result<(), PartialError> {
        self.inside(offset, bytes.len() as u64)?;
        Ok(crate::positioned::write_all_at(&self.file, bytes, offset)?)
    }

    /// Make `written` count: sync the file's bytes, then record the range durably. Give it only a
    /// range every byte of which a returned [`Partial::write_at`] wrote.
    pub fn fence(&mut self, written: Range<u64>) -> Result<(), PartialError> {
        self.inside(written.start, written.end.saturating_sub(written.start))?;
        self.file.sync_data()?;
        self.fenced.insert(written);
        Ok(self.fenced.store(&self.dir, Path::new(&self.identity.name(EXTENTS_SUFFIX)), &self.identity)?)
    }

    /// Place the whole, verified file at `name` in the same directory and forget the partial.
    /// `AlreadyExists` (through [`PartialError::Io`]) when `name` is taken: never an overwrite, and
    /// the partial is kept. A file whose sha256 is wrong is forgotten, so the next open starts clean.
    pub fn publish(self, name: &Path) -> Result<(), PartialError> {
        let missing = self.identity.length - self.fenced.covered();
        if missing > 0 {
            return Err(PartialError::Incomplete { missing });
        }
        if self.sha256()? != self.identity.sha256 {
            self.forget()?;
            return Err(PartialError::DigestMismatch);
        }
        self.file.sync_all()?;
        self.dir.hard_link(self.identity.name(DATA_SUFFIX), &self.dir, name)?;
        super::os::sync_placed(&self.dir, name)?;
        Ok(self.forget()?)
    }

    fn inside(&self, start: u64, len: u64) -> Result<(), PartialError> {
        let length = self.identity.length;
        match start.checked_add(len) {
            Some(end) if end <= length => Ok(()),
            _ => Err(PartialError::OutOfBounds { start, end: start.saturating_add(len), length }),
        }
    }

    /// The sha256 of the file as it is on this handle, read in blocks at offsets.
    fn sha256(&self) -> io::Result<[u8; 32]> {
        let mut hasher = Sha256::new();
        let mut block = vec![0u8; VERIFY_BLOCK];
        let mut at = 0u64;
        while at < self.identity.length {
            let want = usize::try_from(self.identity.length - at).map_or(VERIFY_BLOCK, |left| left.min(VERIFY_BLOCK));
            crate::positioned::read_exact_at(&self.file, &mut block[..want], at)?;
            hasher.update(&block[..want]);
            at += want as u64;
        }
        Ok(hasher.finalize().into())
    }

    /// Remove both names, coverage first: a crash between the two leaves bytes that cover nothing,
    /// never coverage of bytes that are gone. The handle closes under the directory lock.
    fn forget(self) -> io::Result<()> {
        let _directory = super::lock(&self.dir, Path::new(DIRECTORY_LOCK), true)?;
        let removed = remove(&self.dir, &self.identity);
        drop(self.file);
        removed
    }
}

/// How much of the file one verification read holds: one megabyte, the block a sequential read of a
/// multi-gigabyte model file is cheap at and small enough to stay out of the memory budget.
const VERIFY_BLOCK: usize = 1 << 20;

/// Remove every partial in `dir` that no writer holds and that is not in `wanted` (a fetch that will
/// be resumed keeps its bytes across lives). The number of partials removed.
pub fn sweep(dir: &Dir, wanted: &[Identity]) -> io::Result<usize> {
    let _directory = super::lock(dir, Path::new(DIRECTORY_LOCK), true)?;
    let mut unwanted = Vec::new();
    for entry in dir.entries()? {
        let name = entry?.file_name();
        let Some(identity) = name.to_str().and_then(Identity::of_name) else { continue };
        if !wanted.contains(&identity) && !unwanted.contains(&identity) {
            unwanted.push(identity);
        }
    }
    let mut removed = 0;
    for identity in unwanted {
        let idle = match dir.open_with(identity.name(DATA_SUFFIX), OpenOptions::new().read(true).write(true)) {
            Ok(file) => hold(&file.into_std())?.is_some(),
            // coverage whose bytes are already gone: a removal a crash interrupted
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => true,
            Err(other) => return Err(other),
        };
        if idle {
            remove(dir, &identity)?;
            removed += 1;
        }
    }
    Ok(removed)
}

/// Take the writer's lock on `file`: `None` while another handle holds it.
fn hold(file: &File) -> io::Result<Option<()>> {
    match file.try_lock() {
        Ok(()) => Ok(Some(())),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn remove(dir: &Dir, identity: &Identity) -> io::Result<()> {
    for suffix in [EXTENTS_SUFFIX, DATA_SUFFIX] {
        match dir.remove_file(identity.name(suffix)) {
            Ok(()) => {}
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => {}
            Err(other) => return Err(other),
        }
    }
    Ok(())
}
