//! Which bytes of a partial are fenced: sorted, disjoint byte ranges, and the record they are kept in
//! beside the file. The record is raw little-endian words behind the identity it was written for and
//! its state (open, or sealed for placement), so one left by another revision covers nothing.

use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

use cap_std::fs::{Dir, OpenOptions};

use super::Identity;

const WORD: usize = std::mem::size_of::<u64>();
/// What heads the record: the digest, the length, then the state word.
const HEAD: usize = 32 + 2 * WORD;
const OPEN: u64 = 0;
const SEALED: u64 = 1;

/// What the record beside a partial says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Kept {
    /// Still being fetched: these ranges are fenced.
    Open(Extents),
    /// Whole and verified, and from here on possibly linked at its destination: never written again.
    Sealed,
}

/// Byte ranges known to be on disk. Never empty ranges, never touching or overlapping ones.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Extents(Vec<Range<u64>>);

impl Extents {
    /// Add `new`, joining every range it touches.
    pub fn insert(&mut self, new: Range<u64>) {
        if new.is_empty() {
            return;
        }
        let first = self.0.partition_point(|have| have.end < new.start);
        let last = self.0.partition_point(|have| have.start <= new.end);
        let (mut start, mut end) = (new.start, new.end);
        if first < last {
            start = start.min(self.0[first].start);
            end = end.max(self.0[last - 1].end);
        }
        self.0.splice(first..last, std::iter::once(start..end));
    }

    /// The ranges of a `length`-byte file that are not covered, in order.
    pub fn missing(&self, length: u64) -> Vec<Range<u64>> {
        let mut holes = Vec::new();
        let mut at = 0u64;
        for have in &self.0 {
            if have.start > at {
                holes.push(at..have.start);
            }
            at = have.end;
        }
        if at < length {
            holes.push(at..length);
        }
        holes
    }

    /// How many bytes are covered.
    pub fn covered(&self) -> u64 {
        self.0.iter().map(|have| have.end - have.start).sum()
    }

    /// Replace the record at `name` in `dir` durably with this coverage, still open.
    pub(super) fn store(&self, dir: &Dir, name: &Path, identity: &Identity) -> io::Result<()> {
        replace(dir, name, &record(identity, OPEN, &self.0))
    }

    fn of_body(body: &[u8], identity: &Identity) -> Option<Self> {
        if !body.len().is_multiple_of(2 * WORD) {
            return None;
        }
        let mut kept = Vec::with_capacity(body.len() / (2 * WORD));
        let mut at = 0u64;
        for pair in body.chunks_exact(2 * WORD) {
            let (start, end) = pair.split_at_checked(WORD)?;
            let (start, end) = (word(start)?, word(end)?);
            // in order, apart, non-empty and inside the file: anything else was not written by `store`
            if start >= end || end > identity.length || (!kept.is_empty() && start <= at) {
                return None;
            }
            at = end;
            kept.push(start..end);
        }
        Some(Self(kept))
    }
}

impl Kept {
    /// What is kept for `identity` at `name` in `dir`: `None` for a record that is absent, written
    /// for another identity, or not one `store` or `seal` wrote. Such a record says nothing of the
    /// file beside it, not even that it is unlinked, so the caller trusts none of that file.
    pub(super) fn read(dir: &Dir, name: &Path, identity: &Identity) -> io::Result<Option<Self>> {
        let mut record = Vec::new();
        match dir.open_with(name, OpenOptions::new().read(true)) {
            Ok(mut file) => file.read_to_end(&mut record)?,
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(other) => return Err(other),
        };
        Ok(Self::of_record(&record, identity))
    }

    /// Replace the record at `name` in `dir` durably with the seal.
    pub(super) fn seal(dir: &Dir, name: &Path, identity: &Identity) -> io::Result<()> {
        replace(dir, name, &record(identity, SEALED, &[]))
    }

    fn of_record(record: &[u8], identity: &Identity) -> Option<Self> {
        let (head, body) = record.split_at_checked(HEAD)?;
        let (sha256, rest) = head.split_at_checked(32)?;
        let (length, state) = rest.split_at_checked(WORD)?;
        if sha256 != identity.sha256 || word(length)? != identity.length {
            return None;
        }
        match word(state)? {
            // an open record with no range vouches for nothing, and is one cleared bit from a seal:
            // read as no record, so the file beside it is let go, never taken for an unlinked one
            OPEN if !body.is_empty() => Extents::of_body(body, identity).map(Kept::Open),
            SEALED if body.is_empty() => Some(Kept::Sealed),
            _ => None,
        }
    }
}

fn record(identity: &Identity, state: u64, ranges: &[Range<u64>]) -> Vec<u8> {
    let mut record = Vec::with_capacity(HEAD + ranges.len() * 2 * WORD);
    record.extend_from_slice(&identity.sha256);
    record.extend_from_slice(&identity.length.to_le_bytes());
    record.extend_from_slice(&state.to_le_bytes());
    for have in ranges {
        record.extend_from_slice(&have.start.to_le_bytes());
        record.extend_from_slice(&have.end.to_le_bytes());
    }
    record
}

fn replace(dir: &Dir, name: &Path, record: &[u8]) -> io::Result<()> {
    let mut staging = super::super::Staging::new(dir)?;
    staging.write_all(record)?;
    staging.replace(name)
}

fn word(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}
