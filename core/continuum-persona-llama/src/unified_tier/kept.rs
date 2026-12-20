//! A stream's kept points (UNIFIED-PAGING.md, "A kept point is a block"): each point's recurrent rows are one extent
//! of a slab this owner holds beside her KV memory. One `Blocks` is one stream, so this is per stream. A point is
//! written where it will lie (`PersonaCheckpoint::take_into` over the reservation) and the ladder holds its handle;
//! nothing here knows how many points a stream keeps. Room is opened at her first point, one point's worth, and each
//! slab opened after holds twice the last: the growth follows what she actually keeps, never a count set ahead.

use std::path::PathBuf;
use std::sync::Arc;

use continuum_blocks::slab::{Reserved, Slab, SlabRefusal};
use continuum_blocks::{Region, RegionRefusal, TierKind};
use continuum_persona_engine::persona::MindId;

/// Which of a stream's slabs an extent lies in. Ids only grow, so a slab's file is never another's by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeptKey {
    pub mind: MindId,
    pub slab: u32,
}

/// Where a stream's kept points lie, chosen with her KV's home when her blocks are made. The extent API is the same
/// over both; a refused reservation is never retried in the other.
#[derive(Debug)]
pub(super) enum KeptHome {
    /// Sparse files in this core's directory of live files, mapped: an untouched page costs neither memory nor drive.
    Mapped(PathBuf),
    /// Host memory (a context that is not the Core's shape; examples).
    Native,
}

/// Why a kept point got no room. Each is the reason the ladder reports for a rung it could not keep.
#[derive(Debug, thiserror::Error)]
pub enum KeptRefusal {
    #[error("this context keeps no recurrent rows: a kept point is its header alone")]
    NoRows,
    #[error("a slab of {points} kept points of {rows} bytes is past what this node can address")]
    TooLarge { rows: usize, points: usize },
    #[error("the region for her kept points could not be made: {0}")]
    Region(#[from] RegionRefusal),
    #[error("her kept points' slab refused the run: {0:?}")]
    Slab(SlabRefusal),
}

struct Held {
    slab: Arc<Slab<KeptKey>>,
    file: Option<SlabFile>,
}

/// A stream's slabs of kept points.
pub(super) struct KeptSlabs {
    mind: MindId,
    home: KeptHome,
    /// One point's bytes for this context (`PersonaCheckpoint::rows_bytes`): the same for every point.
    rows: usize,
    align: usize,
    slabs: Vec<Held>,
    next_id: u32,
    /// The points the next slab holds: one, then twice the last opened.
    next_points: usize,
}

impl KeptSlabs {
    pub(super) fn new(mind: MindId, home: KeptHome, rows: usize, align: usize) -> Self {
        Self { mind, home, rows, align, slabs: Vec::new(), next_id: 0, next_points: 1 }
    }

    /// Room for one kept point, lent to be written in place. A run freed by a dropped point is used before any slab
    /// is opened; a slab is opened only when every one she has is full.
    pub(super) fn reserve(&mut self) -> Result<Reserved<'_, KeptKey>, KeptRefusal> {
        if self.rows == 0 {
            return Err(KeptRefusal::NoRows);
        }
        self.reclaim();
        let at = match self.with_room()? {
            Some(at) => at,
            None => self.open()?,
        };
        self.slabs[at].slab.reserve(self.rows, self.align).map_err(KeptRefusal::Slab)
    }

    /// The first slab with a free run for one point. Asked of each slab by taking the run and giving it back, since
    /// only the slab knows its free runs; nothing else of hers takes a run between (her blocks are held `&mut`).
    fn with_room(&self) -> Result<Option<usize>, KeptRefusal> {
        for (at, held) in self.slabs.iter().enumerate() {
            match held.slab.reserve(self.rows, self.align) {
                Ok(_given_back) => return Ok(Some(at)),
                Err(SlabRefusal::Full { .. }) => {}
                Err(other) => return Err(KeptRefusal::Slab(other)),
            }
        }
        Ok(None)
    }

    /// Open the next slab and answer where it is. Every earlier slab and extent stays as it was.
    fn open(&mut self) -> Result<usize, KeptRefusal> {
        let points = self.next_points;
        let too_large = KeptRefusal::TooLarge { rows: self.rows, points };
        let Some(bytes) = self.rows.checked_mul(points) else { return Err(too_large) };
        let Some(after) = self.next_id.checked_add(1) else { return Err(too_large) };
        let key = KeptKey { mind: self.mind, slab: self.next_id };
        let (region, file) = match &self.home {
            KeptHome::Native => (Region::host(TierKind::Unified, bytes, self.align)?, None),
            KeptHome::Mapped(dir) => {
                let Some(len) = super::kv_home::KvMemory::mapped_len(bytes) else { return Err(too_large) };
                let path = dir.join(format!("{}.{}.kept.{}", self.mind.persona.0, self.mind.epoch.0, key.slab));
                (Region::mapped(TierKind::Unified, &path, len)?, Some(SlabFile(path)))
            }
        };
        self.slabs.push(Held { slab: Slab::new(key, region), file });
        self.next_id = after;
        self.next_points = points.saturating_mul(2); // a product past `usize` is refused at the next open
        Ok(self.slabs.len() - 1)
    }

    /// Give back every slab no point lies in, but the largest: a stream that replaces points again and again reuses
    /// that one and maps nothing new. A slab an extent still views is never touched.
    fn reclaim(&mut self) {
        let unused = |held: &Held| Arc::strong_count(&held.slab) == 1 && held.slab.empty();
        let Some(kept) = self.slabs.iter().rposition(unused) else { return };
        let mut at = 0;
        self.slabs.retain(|held| {
            let goes = at != kept && unused(held);
            at += 1;
            !goes
        });
    }

    /// The slabs she holds now (for her footprint and for tests).
    pub(super) fn slabs(&self) -> usize {
        self.slabs.len()
    }
}

/// A slab's file, removed when it drops. Declared after the slab in [`Held`], so the mapping goes first (Windows
/// refuses to delete a mapped file).
struct SlabFile(PathBuf);

impl Drop for SlabFile {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_file(&self.0) {
            continuum_base::probe!(class = "persona.kept.slab_not_removed", file = %self.0.display(), error = %error, "a kept slab's file could not be removed");
        }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if Arc::strong_count(&self.slab) == 1 {
            return; // the last holder: the slab drops, then its file
        }
        // A point's handle outlives her blocks: its mapping lives until that handle drops, so the file stays, for this
        // core's directory to reclaim with the rest of the instance.
        if let Some(file) = self.file.take() {
            continuum_base::probe!(class = "persona.kept.slab_outlived", file = %file.0.display(), "a kept point's handle outlived her blocks");
            std::mem::forget(file);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_engine::persona::{Epoch, PersonaId};

    const ROWS: usize = 4096;

    fn stream(home: KeptHome) -> KeptSlabs {
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        KeptSlabs::new(mind, home, ROWS, 64)
    }

    fn keep(slabs: &mut KeptSlabs, byte: u8) -> continuum_blocks::slab::Extent<KeptKey> {
        let Ok(mut room) = slabs.reserve() else { panic!("test: room for one point") };
        room.bytes_mut().fill(byte);
        room.commit()
    }

    // what this catches: room sized ahead of what a stream keeps (a count the tier does not own), a freed run
    // passed over for a new slab, an earlier point lost or moved when a slab is opened, or every emptied slab
    // kept (a stream that replaces its points would map without bound) or none (it would remap at every keep).
    #[test]
    fn room_follows_what_she_keeps_and_a_freed_run_is_used_first() {
        let mut hers = stream(KeptHome::Native);
        assert_eq!(hers.slabs(), 0, "no point kept, no room made");
        let first = keep(&mut hers, 1);
        assert_eq!(hers.slabs(), 1);
        let second = keep(&mut hers, 2); // the first slab holds one point: this opens one of two
        let third = keep(&mut hers, 3);
        assert_eq!(hers.slabs(), 2, "the second slab held two points");
        assert_eq!(first.read(|b| b[0]), 1, "an earlier point is where it was after a slab is opened");
        drop(second);
        let again = keep(&mut hers, 4);
        assert_eq!(hers.slabs(), 2, "the freed run was used before any slab was opened");
        drop((first, third, again));
        let _ = keep(&mut hers, 5);
        assert_eq!(hers.slabs(), 1, "of the emptied slabs the largest is kept and reused");
        let mut none = KeptSlabs::new(hers.mind, KeptHome::Native, 0, 64);
        assert!(matches!(none.reserve().map(|_| ()), Err(KeptRefusal::NoRows)));
    }

    // what this catches: a mapped slab's file named for another stream or slab, left behind when its last point
    // drops (a parked mind's dead rungs would hold drive forever), or removed while a point still views it.
    #[test]
    fn a_mapped_slab_is_her_file_until_its_last_point_drops() {
        let dir = tempfile::tempdir().expect("a directory");
        let mut hers = stream(KeptHome::Mapped(dir.path().to_path_buf()));
        let files = || std::fs::read_dir(dir.path()).expect("read").count();
        let point = keep(&mut hers, 7);
        assert_eq!(files(), 1);
        let name = format!("{}.{}.kept.0", hers.mind.persona.0, hers.mind.epoch.0);
        assert!(dir.path().join(name).exists());
        drop(hers);
        assert_eq!(files(), 1, "a point still views it");
        assert_eq!(point.read(|b| b[ROWS - 1]), 7);
        let mut hers = stream(KeptHome::Mapped(dir.path().to_path_buf()));
        drop(keep(&mut hers, 8));
        drop(hers);
        assert_eq!(files(), 1, "her own slab went with her; the other stream's stays");
    }
}
