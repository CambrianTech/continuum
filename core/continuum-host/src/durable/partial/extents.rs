//! Which bytes of a partial are fenced: sorted, disjoint byte ranges, and the block they are kept in
//! beside the file. The block is raw little-endian words behind the identity it was written for, so
//! a block left by another revision of the same name covers nothing.

use std::io::{self, Read};
use std::ops::Range;
use std::path::Path;

use cap_std::fs::{Dir, OpenOptions};

use super::Identity;

const WORD: usize = std::mem::size_of::<u64>();
/// The identity that heads the block: the digest, then the length.
const HEAD: usize = 32 + WORD;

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

    /// The coverage kept for `identity` at `name` in `dir`. A block that is absent, written for
    /// another identity, or not a valid set of ranges inside the file covers nothing: coverage is
    /// only ever what a fence recorded, so the bytes it cannot vouch for are fetched again.
    pub(super) fn read(dir: &Dir, name: &Path, identity: &Identity) -> io::Result<Self> {
        let mut block = Vec::new();
        match dir.open_with(name, OpenOptions::new().read(true)) {
            Ok(mut file) => file.read_to_end(&mut block)?,
            Err(absent) if absent.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(other) => return Err(other),
        };
        Ok(Self::of_block(&block, identity).unwrap_or_default()) // no valid record = nothing fenced: those bytes are fetched again
    }

    /// Replace the block at `name` in `dir` durably with this coverage.
    pub(super) fn store(&self, dir: &Dir, name: &Path, identity: &Identity) -> io::Result<()> {
        let mut block = Vec::with_capacity(HEAD + self.0.len() * 2 * WORD);
        block.extend_from_slice(&identity.sha256);
        block.extend_from_slice(&identity.length.to_le_bytes());
        for have in &self.0 {
            block.extend_from_slice(&have.start.to_le_bytes());
            block.extend_from_slice(&have.end.to_le_bytes());
        }
        let mut staging = super::super::Staging::new(dir)?;
        staging.write_all(&block)?;
        staging.replace(name)
    }

    fn of_block(block: &[u8], identity: &Identity) -> Option<Self> {
        let (head, body) = block.split_at_checked(HEAD)?;
        let (sha256, length) = head.split_at_checked(32)?;
        if sha256 != identity.sha256 || word(length)? != identity.length || body.len() % (2 * WORD) != 0 {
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

fn word(bytes: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.try_into().ok()?))
}
