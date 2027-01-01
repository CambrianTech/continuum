//! What a kept point's rows answer to (UNIFIED-PAGING "A kept point is a block"): the digest of the rows alone,
//! what one process knows of it, and the seal a stop signs over it with everything the point is bound to. Two
//! levels, so a stop seals rows it has already hashed without reading them, and a claim a stop recorded is carried
//! as a claim until the bytes prove it.

use continuum_blocks::slab::Extent;
use continuum_persona_engine::persona::MindId;
use llama::CheckpointHeader;
use sha2::{Digest, Sha256};

use super::kept::KeptKey;

/// What a kept point's rows hash to, alone: their length and bytes under a tag of its own, so it is never mistaken
/// for a seal. An extent is immutable once committed, so this is computed at most once per process for a point and
/// travels with it: a stop seals over it and reads no row it has already hashed (the M5, 2027-01-01: a stop re-read
/// 17 GB of rows, most of them of streams that had not run since the stop before, 63 s of a 142 s stop).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowsDigest([u8; 32]);

impl RowsDigest {
    pub fn of(rows: &[u8]) -> Self {
        let mut hash = Sha256::new();
        hash.update(b"continuum.kept.rows");
        hash.update((rows.len() as u64).to_le_bytes());
        hash.update(rows);
        Self(hash.finalize().into())
    }

    /// One read back from a stop's record: a claim about rows nobody in this process has read.
    pub fn recorded(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// What this process knows of a sealed point's rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptContent {
    /// Written under this core's hands and never hashed: a stop hashes it once, then.
    Fresh,
    /// Hashed from the bytes in this process.
    Known(RowsDigest),
    /// What a stop recorded, under an outer seal that matched ([`Restored::claim`]): never read here. It becomes
    /// `Known` only when the bytes hash to it ([`Self::proved_by`]), which her first rewind requires.
    Claimed(RowsDigest),
}

impl KeptContent {
    /// The digest a stop seals over without reading a row, when there is one. A claim is carried as the claim it
    /// was: sealing it again says nothing new of the bytes, and the next start holds it as `Claimed` again.
    pub fn sealed(&self) -> Option<RowsDigest> {
        match self {
            Self::Fresh => None,
            Self::Known(rows) | Self::Claimed(rows) => Some(*rows),
        }
    }

    /// Before a rewind reads `rows`: a claim is checked against the bytes and becomes known; false is that rung lost.
    pub fn proved_by(&mut self, rows: &Extent<KeptKey>) -> bool {
        let Self::Claimed(claimed) = *self else { return true };
        let holds = rows.read(RowsDigest::of) == claimed; // cold: a restored point's first rewind only
        if holds {
            *self = Self::Known(claimed);
        }
        holds
    }
}

/// What a kept point's rows are bound to: the stop that handed them over, whose they are, which rung, the basis the
/// ladder kept it under and the header it rewinds with. The digest covers these values, the rows' length and their
/// [`RowsDigest`], so rows paired with another header, rung, basis or stop are refused before a rewind (file length
/// cannot say whose rows they are), and a record whose values were exchanged with another point's is refused before
/// its claim is held at all.
#[derive(Clone, Copy, Debug)]
pub struct Seal<'a> {
    pub generation: u64,
    pub mind: MindId,
    pub slot: u32,
    pub end: u64,
    /// The ladder's basis identity, exact bytes (an empty basis is its own value).
    pub basis: &'a str,
    pub header: CheckpointHeader,
}

/// The digest's layout. A change to what is hashed or its order is a new number: an older digest never matches.
/// 2 (2027-01-01): the rows enter as their length and [`RowsDigest`], where 1 hashed the rows themselves.
const SEAL_VERSION: u32 = 2;
/// The layout the stops before 2 wrote, read by [`Restored::converted`] alone.
const FIRST_SEAL_VERSION: u32 = 1;

impl Seal<'_> {
    /// The digest of rows of `len` bytes hashing to `rows` under this seal: every value by itself in a fixed
    /// little-endian order, variable parts length-prefixed, never a struct's memory.
    pub fn digest(&self, len: u64, rows: RowsDigest) -> [u8; 32] {
        let mut hash = self.bound(SEAL_VERSION);
        hash.update(len.to_le_bytes());
        hash.update(rows.bytes());
        hash.finalize().into()
    }

    /// The digest a stop of the first layout recorded for `rows`.
    pub(super) fn first_digest(&self, rows: &[u8]) -> [u8; 32] {
        let mut hash = self.bound(FIRST_SEAL_VERSION);
        hash.update((rows.len() as u64).to_le_bytes());
        hash.update(rows);
        hash.finalize().into()
    }

    /// Everything a seal binds but the rows, under `version`.
    fn bound(&self, version: u32) -> Sha256 {
        let header = &self.header;
        let mut hash = Sha256::new();
        hash.update(b"continuum.kept");
        hash.update(version.to_le_bytes());
        hash.update(self.generation.to_le_bytes());
        hash.update(self.mind.persona.0.as_bytes());
        hash.update(self.mind.epoch.0.to_le_bytes());
        hash.update(self.slot.to_le_bytes());
        hash.update(self.end.to_le_bytes());
        hash.update((self.basis.len() as u64).to_le_bytes());
        hash.update(self.basis.as_bytes());
        hash.update(header.owner.persona.to_le_bytes());
        hash.update(header.owner.epoch.to_le_bytes());
        hash.update(header.layout.to_le_bytes());
        hash.update(header.pos.to_le_bytes());
        hash.update(header.rs_pos.to_le_bytes());
        hash.update(header.rs_idx.to_le_bytes());
        hash.update(header.rs_pend.to_le_bytes());
        hash.update(header.rs_max.to_le_bytes());
        hash.update([u8::from(header.has_state)]);
        hash
    }
}

/// What a stop recorded a kept point's rows must answer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptSeal {
    /// The rows' own digest and the seal over it.
    Rows { rows: RowsDigest, outer: [u8; 32] },
    /// A stop of the first layout: one digest over the seal's values and the rows. Read by [`Restored::converted`],
    /// the only way such a point comes back; no stop writes it.
    First([u8; 32]),
}
