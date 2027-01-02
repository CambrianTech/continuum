//! A stream's kept points (UNIFIED-PAGING.md, "A kept point is a block"): each point's recurrent rows are one extent
//! of a slab this owner holds beside her KV memory. One `Blocks` is one stream, so this is per stream. A point is
//! written where it will lie (`PersonaCheckpoint::take_into` over the reservation) and the ladder holds its handle;
//! nothing here knows how many points a stream keeps. Room is opened at her first point, one point's worth, and each
//! slab opened after holds twice the last: the growth follows what she actually keeps, never a count set ahead.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use continuum_blocks::slab::{Extent, Place, Reserved, Slab, SlabRefusal};
use continuum_blocks::{Region, RegionRefusal, TierKind};
use continuum_persona_engine::persona::MindId;
use super::kv_home::{KvFile, KvMemory, Takeover, TakeoverRefusal, Use};
use super::seal::{KeptContent, KeptSeal, RowsDigest, Seal};

/// Which of a stream's slabs an extent lies in. Ids only grow, so a slab's file is never another's by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeptKey {
    pub mind: MindId,
    pub slab: u32,
}

pub enum KeptTake {
    /// Her rows were written into this committed extent: it rewinds her from its bytes and crosses a stop with her.
    Rows(Extent<KeptKey>),
    /// A sequence that has decoded nothing holds no recurrent rows: the take wrote nothing, its run returned to the
    /// slab, and her point is a header that rewinds from zero bytes.
    Stateless,
    /// The ordinary take of a context with no recurrent rows: the handle holds her whole point.
    Ordinary,
}

/// Where a stream's kept points lie, chosen with her KV's home when her blocks are made. The extent API is the same
/// over both; a refused reservation is never retried in the other.
#[derive(Debug)]
pub(super) enum KeptHome {
    /// Sparse files in this core's directory of live files, mapped: an untouched page costs neither memory nor drive.
    /// A file a stop left is taken over the way her KV file is (`takeover`).
    Mapped { dir: PathBuf, takeover: Arc<dyn Takeover> },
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
    #[error("a kept point's handle is still held: its slab {slab} cannot be handed over")]
    Outlived { slab: u32 },
    #[error("her kept points' file: {0}")]
    File(#[from] std::io::Error),
    #[error("no room on the drive for a copy of the {bytes} bytes her kept points' file holds")]
    NoGrant { bytes: u64 },
    #[error("this drive gives a file no second name: her kept points' file could not cross the next stop")]
    NoLinks,
    #[error("slab {slab} is recorded as {recorded} bytes and its file holds {found}")]
    Length { slab: u32, recorded: u64, found: u64 },
    #[error("a stop recorded kept points for a stream whose points are host memory, which crosses no stop")]
    NoFile,
    #[error("the point's rows lie in no slab of this stream")]
    NotThisStream,
    #[error("the point is sealed for another mind, owner or stop than the one handing it over")]
    SealedElsewhere,
    #[error("slab {slab} records a point of {len} bytes where this context's points are {rows}")]
    PointSize { slab: u32, len: usize, rows: usize },
    #[error("slab {slab} is already live in this stream")]
    SlabLive { slab: u32 },
}

/// A kept point leaving at a stop: the ladder surrenders its extent (a slab's mapping lives while any extent does)
/// with what it is bound to and what is known of its rows.
pub struct Leaving<'a> {
    pub seal: Seal<'a>,
    pub rows: Extent<KeptKey>,
    pub content: KeptContent,
}

/// A kept point as a stop's manifest records it: which rung, where its rows lie, and what they must hash to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeptAt {
    pub slot: u32,
    pub end: u64,
    pub slab: u32,
    /// The slab file's exact length: a file of any other length is not that slab.
    pub slab_bytes: u64,
    pub place: Place,
    pub seal: KeptSeal,
}

/// The points of one slab that did not cross a stop or a start, and why.
#[derive(Debug)]
pub struct Lost {
    pub points: Vec<KeptAt>,
    pub why: KeptRefusal,
}

/// What a stop did with her kept points.
#[derive(Debug, Default)]
pub struct HandedOver {
    /// The points the next start can take back, for the manifest.
    pub kept: Vec<KeptAt>,
    /// Slabs that could not be handed over: their points are not kept across this stop.
    pub lost: Vec<Lost>,
    /// Where the hand-over's time went, for the stop's one report.
    pub cost: HandOverCost,
}

/// The three things a hand-over of kept points waits on, timed apart: a stop that is slow names which.
#[derive(Debug, Default, Clone, Copy)]
pub struct HandOverCost {
    /// Digesting rows nobody had digested (points taken since the last stop), and how many bytes that read.
    pub digested: std::time::Duration,
    pub digested_bytes: u64,
    /// Writing her slabs' pages through their mappings.
    pub flushed: std::time::Duration,
    /// Giving each slab's file the stop's name, durably.
    pub named: std::time::Duration,
}

/// A kept point taken back at a start. Its rows are untouched until the ladder reads them.
pub struct Restored {
    pub at: KeptAt,
    pub rows: Extent<KeptKey>,
}

impl Restored {
    /// The claim this point's record makes of its rows, held only when the record is whole: its outer digest must be
    /// the one `seal` (the stop it was handed over at, the header read back, the basis matched) gives for an extent
    /// of exactly this length and that rows digest. No row is read. `None` is that rung lost: a record whose rung,
    /// end, header, basis, stop, length or rows digest is another's is never carried to a later stop.
    pub fn claim(&self, seal: &Seal<'_>) -> Option<RowsDigest> {
        match self.at.seal {
            KeptSeal::Rows { rows, outer } => (seal.digest(self.rows.len() as u64, rows) == outer).then_some(rows),
            KeptSeal::First(_) => None,
        }
    }

    /// A point a stop of the first layout left, brought to this one: its rows are read once, checked against the
    /// digest that stop recorded under `seal`, and hashed alone, so they are known from the bytes. This writes
    /// nothing; this core's own stop publishes the next generation in this layout. A core that dies before then leaves
    /// that stop's files where they were (`takeover.rs`), and the next start converts again. `None` is that rung
    /// lost; a point already of this layout is not one to convert.
    pub fn converted(&self, seal: &Seal<'_>) -> Option<RowsDigest> {
        let KeptSeal::First(first) = self.at.seal else { return None };
        self.rows.read(|rows| (seal.first_digest(rows) == first).then(|| RowsDigest::of(rows))) // cold: once per point, at a start on what a stop of the first layout left
    }
}

/// What a start took back of her kept points.
pub struct TakenBack {
    pub points: Vec<Restored>,
    pub lost: Vec<Lost>,
}

struct Held {
    slab: Arc<Slab<KeptKey>>,
    /// Her file. Declared after the slab so the mapping goes first (Windows refuses to delete or rename a mapped file).
    file: Option<LiveFile>,
}

/// A mapped slab's file while this core runs on it: removed when the slab's last holder is gone. A point's handle
/// that outlives her blocks keeps the mapping, so then the file stays (reclaimed with the instance's directory).
struct LiveFile {
    file: KvFile,
    slab: Weak<Slab<KeptKey>>,
}

impl LiveFile {
    fn of(slab: &Arc<Slab<KeptKey>>, file: KvFile) -> Self {
        Self { file, slab: Arc::downgrade(slab) }
    }
}

impl Drop for LiveFile {
    fn drop(&mut self) {
        if self.slab.strong_count() > 0 {
            self.file.disown();
        }
    }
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
        let (region, path) = match &self.home {
            KeptHome::Native => (Region::host(TierKind::Unified, bytes, self.align)?, None),
            KeptHome::Mapped { dir, .. } => {
                let Some(len) = KvMemory::mapped_len(bytes) else { return Err(too_large) };
                let path = dir.join(live_name(self.mind, key.slab));
                (Region::mapped(TierKind::Unified, &path, len)?, Some(path))
            }
        };
        let slab = Slab::new(key, region);
        let file = path.map(|path| LiveFile::of(&slab, KvFile::ours(path)));
        self.slabs.push(Held { slab, file });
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
}

impl KeptSlabs {
    /// Hand her kept points to the next start (as her KV file is handed over): each slab that holds a surrendered
    /// point has every changed page written and its file synced, its mapping dropped, and one durable rename into
    /// `dir` under a name of this stop's `generation`. Rows never hashed are hashed here, so keeping a point costs no
    /// hash; rows whose digest is known or claimed are sealed over it unread. A slab a handle still views is never
    /// unmapped: its points are reported lost. Slabs with nothing surrendered go with her blocks. The caller
    /// publishes its manifest after.
    pub(super) fn hand_over<'a>(&mut self, leaving: impl IntoIterator<Item = Leaving<'a>>, dir: &Path, generation: u64) -> HandedOver {
        let mut done = HandedOver::default();
        let held = std::mem::take(&mut self.slabs);
        let owner = super::owner_of(self.mind);
        // each surrendered point is recorded against the slab its rows actually lie in (the handle's own slab, never
        // a number), and only when it is sealed for this mind and this stop: every one ends kept or lost
        let mut recorded: Vec<(usize, KeptAt)> = Vec::new();
        for Leaving { seal, rows, content } in leaving {
            let slab = rows.slab();
            let hashed = content.sealed().unwrap_or_else(|| { // rows never hashed are hashed here, once — cold: a stop
                let began = std::time::Instant::now();
                let fresh = rows.read(RowsDigest::of);
                done.cost.digested += began.elapsed();
                done.cost.digested_bytes += rows.len() as u64;
                fresh
            });
            let at = KeptAt { slot: seal.slot, end: seal.end, slab: slab.key().slab, slab_bytes: slab.capacity() as u64, place: rows.place(), seal: KeptSeal::Rows { rows: hashed, outer: seal.digest(rows.len() as u64, hashed) } };
            let hers = held.iter().position(|held| Arc::ptr_eq(&held.slab, slab));
            let sealed_here = seal.mind == self.mind && seal.generation == generation && seal.header.owner == owner;
            match hers {
                Some(which) if sealed_here => recorded.push((which, at)),
                Some(_) => done.lost.push(Lost { points: vec![at], why: KeptRefusal::SealedElsewhere }),
                None => done.lost.push(Lost { points: vec![at], why: KeptRefusal::NotThisStream }),
            }
        } // every surrendered extent is dropped here: only a handle the ladder kept back still views a slab
        for (which, held) in held.into_iter().enumerate() {
            let id = held.slab.key().slab;
            let (hers, rest): (Vec<_>, Vec<_>) = recorded.into_iter().partition(|(of, _)| *of == which);
            recorded = rest;
            if hers.is_empty() {
                continue; // nothing of this slab crosses the stop: it goes, and its file with it
            }
            let points = hers.into_iter().map(|(_, at)| at);
            match held.leave(&dir.join(kept_name(self.mind, generation, id)), &mut done.cost) {
                Ok(()) => done.kept.extend(points),
                Err(why) => done.lost.push(Lost { points: points.collect(), why }), // cold: a stop, once per refused slab
            }
        }
        done
    }

    /// Her kept points back from what the stop of `generation` left in `from`, for the manifest's `kept`. Each slab's
    /// file is refused unless it is exactly the length recorded, then taken over the way her KV file is and mapped;
    /// each point is its extent where the stop recorded it, two never sharing a byte. No row is read: the ladder
    /// holds a point's claim ([`Restored::claim`]) and proves it from the bytes before its first rewind. A slab that cannot be taken back loses its points, never
    /// the others.
    pub(super) fn restored(&mut self, kept: &[KeptAt], from: &Path, generation: u64) -> TakenBack {
        let mut points = Vec::with_capacity(kept.len());
        let mut lost = Vec::new();
        let mut seen: Vec<u32> = Vec::new();
        for first in kept {
            let id = first.slab;
            if seen.contains(&id) {
                continue;
            }
            seen.push(id);
            let hers: Vec<KeptAt> = kept.iter().filter(|at| at.slab == id).copied().collect(); // cold: a start, once per slab
            match self.take_back(&hers, &from.join(kept_name(self.mind, generation, id))) {
                Ok(taken) => points.extend(taken),
                Err(why) => lost.push(Lost { points: hers, why }),
            }
        }
        TakenBack { points, lost }
    }

    fn take_back(&mut self, hers: &[KeptAt], kept: &Path) -> Result<Vec<Restored>, KeptRefusal> {
        let KeptHome::Mapped { dir, takeover } = &self.home else { return Err(KeptRefusal::NoFile) };
        let Some(first) = hers.first() else { return Ok(Vec::new()) };
        let (id, recorded) = (first.slab, first.slab_bytes);
        if self.slabs.iter().any(|held| held.slab.key().slab == id) {
            return Err(KeptRefusal::SlabLive { slab: id });
        }
        if let Some(odd) = hers.iter().find(|at| self.rows == 0 || at.place.len != self.rows) {
            return Err(KeptRefusal::PointSize { slab: id, len: odd.place.len, rows: self.rows });
        }
        let found = std::fs::metadata(kept)?.len();
        let whole = usize::try_from(recorded).ok().filter(|len| KvMemory::mapped_len(*len) == Some(*len));
        let Some(len) = whole.filter(|_| found == recorded && hers.iter().all(|at| at.slab_bytes == recorded)) else {
            return Err(KeptRefusal::Length { slab: id, recorded, found });
        };
        let live = dir.join(live_name(self.mind, id));
        let file = takeover.open(kept, &live, Use::Read).map_err(|why| match why {
            TakeoverRefusal::File(why) => KeptRefusal::File(why),
            TakeoverRefusal::NoGrant { bytes } => KeptRefusal::NoGrant { bytes },
            TakeoverRefusal::NoLinks => KeptRefusal::NoLinks,
        })?;
        let region = Region::opened(TierKind::Unified, continuum_blocks::MappedRegion::open_exact(file.path(), len)?);
        let slab = Slab::new(KeptKey { mind: self.mind, slab: id }, region);
        let mut taken = Vec::new();
        for at in hers {
            // a refused place drops `taken` and the slab: the file at `kept` is where the manifest names it
            let rows = slab.adopt(at.place, self.align).map_err(KeptRefusal::Slab)?;
            taken.push(Restored { at: *at, rows });
        }
        if file.published() {
            // the stop's own file, mapped where it lies: it is the last good generation until the next manifest, so
            // no run of it is ever written again, whichever points are dropped; new points open another slab
            slab.seal();
        }
        let file = Some(LiveFile::of(&slab, file));
        self.slabs.push(Held { slab, file });
        self.next_id = self.next_id.max(id.saturating_add(1));
        if let Some(points) = len.checked_div(self.rows) {
            self.next_points = self.next_points.max(points.max(1).saturating_mul(2));
        }
        Ok(taken)
    }
}

impl Held {
    /// This slab's file to `to`, the next start's: pages written, mapping dropped, synced, one durable rename.
    fn leave(self, to: &Path, cost: &mut HandOverCost) -> Result<(), KeptRefusal> {
        let Held { slab, file } = self;
        let Some(mut live) = file else { return Err(KeptRefusal::NoFile) };
        let flushing = std::time::Instant::now();
        let flushed = slab.flush();
        cost.flushed += flushing.elapsed();
        flushed?;
        let id = slab.key().slab;
        match Arc::try_unwrap(slab) {
            Ok(last) => drop(last), // the mapping goes before the rename
            Err(_viewed) => return Err(KeptRefusal::Outlived { slab: id }), // it stays mapped, its file where it is
        }
        let naming = std::time::Instant::now();
        let named = live.file.hand_over(to);
        cost.named += naming.elapsed();
        Ok(named?)
    }
}

/// A slab's file while this core runs on it.
fn live_name(mind: MindId, slab: u32) -> String {
    format!("{}.{}.kept.{slab}", mind.persona.0, mind.epoch.0)
}

/// A slab's file as a stop leaves it: named for the stop, so no other stop's file is ever taken for it.
fn kept_name(mind: MindId, generation: u64, slab: u32) -> String {
    format!("{}", SealedName { persona: mind.persona.0, epoch: mind.epoch.0, generation, slab })
}

/// The identity a sealed slab's file name carries: whose, of which epoch, left by which stop, which slab. The one
/// reader and writer of that name, so whoever sweeps the store asks it and never matches a suffix (the M5,
/// 2026-12-23: a sweep that knew only `.kept` left 538 sealed slabs of 42 stops on flash, 255 GB allocated).
/// A slab's file while a core runs on it has four parts, never five, and is never one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SealedName {
    pub persona: uuid::Uuid,
    pub epoch: u64,
    pub generation: u64,
    pub slab: u32,
}

impl SealedName {
    /// The identity `name` carries, when it is exactly a sealed slab's: every part present and whole. Anything else
    /// (a working slab, a staging file, a name with more or fewer parts) is not one.
    pub fn parse(name: &str) -> Option<Self> {
        /// A number as this owner writes one: digits only, no sign, no padding.
        fn number(part: &str) -> Option<&str> {
            (part.bytes().all(|b| b.is_ascii_digit()) && (part == "0" || !part.starts_with('0'))).then_some(part)
        }
        let mut parts = name.split('.');
        let hers = parts.next()?;
        let persona = uuid::Uuid::parse_str(hers).ok()?;
        let mut written = [0u8; uuid::fmt::Hyphenated::LENGTH];
        if persona.hyphenated().encode_lower(&mut written) != hers {
            return None; // another spelling of her id is not a name this owner wrote
        }
        let epoch = number(parts.next()?)?.parse().ok()?;
        if parts.next()? != "kept" {
            return None;
        }
        let generation = number(parts.next()?)?.parse().ok()?;
        let slab = number(parts.next()?)?.parse().ok()?;
        parts.next().is_none().then_some(Self { persona, epoch, generation, slab })
    }
}

impl std::fmt::Display for SealedName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.kept.{}.{}", self.persona, self.epoch, self.generation, self.slab)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use llama::CheckpointHeader;
    use continuum_persona_engine::persona::{Epoch, PersonaId};

    const ROWS: usize = 4096;

    fn stream(home: KeptHome) -> KeptSlabs {
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        KeptSlabs::new(mind, home, ROWS, 64)
    }

    /// Every way a file is taken over that this filesystem allows: the copy-and-read adapter everywhere, clones
    /// where it makes them. A test of what crosses a stop runs under each.
    fn takeovers() -> Vec<Arc<dyn Takeover>> {
        let probe = tempfile::tempdir().expect("a directory to ask the filesystem in");
        let regions: Arc<dyn continuum_blocks::Regions> = Arc::new(continuum_blocks::fixtures::Pages(TierKind::Ram));
        let mut every: Vec<Arc<dyn Takeover>> = vec![Arc::new(super::super::kv_home::Granted { regions, links: true })];
        if matches!(continuum_host::cow_clone::clones_files(probe.path()), Ok(true)) {
            every.push(Arc::new(super::super::kv_home::Clones));
        }
        every
    }

    fn mapped_by(dir: &Path, takeover: &Arc<dyn Takeover>) -> KeptHome {
        KeptHome::Mapped { dir: dir.to_path_buf(), takeover: Arc::clone(takeover) }
    }

    /// A home for a stream that takes nothing over (its slabs are all new).
    fn mapped(dir: &Path) -> KeptHome {
        mapped_by(dir, &(Arc::new(super::super::kv_home::Clones) as Arc<dyn Takeover>))
    }

    fn header(pos: i32) -> CheckpointHeader {
        CheckpointHeader { owner: llama::PersonaOwner { persona: 0xA, epoch: 1 }, layout: 9, pos, rs_pos: pos, rs_idx: 1, rs_pend: 0, rs_max: 2, has_state: true }
    }

    fn header_of(mind: MindId, pos: i32) -> CheckpointHeader {
        CheckpointHeader { owner: crate::unified_tier::owner_of(mind), ..header(pos) }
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
        assert_eq!(hers.slabs.len(), 0, "no point kept, no room made");
        let first = keep(&mut hers, 1);
        assert_eq!(hers.slabs.len(), 1);
        let second = keep(&mut hers, 2); // the first slab holds one point: this opens one of two
        let third = keep(&mut hers, 3);
        assert_eq!(hers.slabs.len(), 2, "the second slab held two points");
        assert_eq!(first.read(|b| b[0]), 1, "an earlier point is where it was after a slab is opened");
        drop(second);
        let again = keep(&mut hers, 4);
        assert_eq!(hers.slabs.len(), 2, "the freed run was used before any slab was opened");
        drop((first, third, again));
        let _ = keep(&mut hers, 5);
        assert_eq!(hers.slabs.len(), 1, "of the emptied slabs the largest is kept and reused");
        let mut none = KeptSlabs::new(hers.mind, KeptHome::Native, 0, 64);
        assert!(matches!(none.reserve().map(|_| ()), Err(KeptRefusal::NoRows)));
    }

    // what this catches: a mapped slab's file named for another stream or slab, left behind when its last point
    // drops (a parked mind's dead rungs would hold drive forever), or removed while a point still views it.
    #[test]
    fn a_mapped_slab_is_her_file_until_its_last_point_drops() {
        let dir = tempfile::tempdir().expect("a directory");
        let mut hers = stream(mapped(dir.path()));
        let files = || std::fs::read_dir(dir.path()).expect("read").count();
        let point = keep(&mut hers, 7);
        assert_eq!(files(), 1);
        let name = format!("{}.{}.kept.0", hers.mind.persona.0, hers.mind.epoch.0);
        assert!(dir.path().join(name).exists());
        drop(hers);
        assert_eq!(files(), 1, "a point still views it");
        assert_eq!(point.read(|b| b[ROWS - 1]), 7);
        let mut hers = stream(mapped(dir.path()));
        drop(keep(&mut hers, 8));
        drop(hers);
        assert_eq!(files(), 1, "her own slab went with her; the other stream's stays");
    }

    // what this catches: kept points that do not survive a stop (every rung re-prefilled after a restart), a slab
    // file the next start cannot find or takes for another stop's, rows read back under another rung, basis, header
    // or stop accepted as hers, and a point's handle left outstanding unmapping a slab under it.
    #[test]
    fn kept_points_cross_a_stop_bound_to_their_rung_basis_header_and_stop() {
        for takeover in &takeovers() {
            kept_points_cross_a_stop_bound_to_their_rung_basis_header_and_stop_under(takeover);
        }
    }

    fn kept_points_cross_a_stop_bound_to_their_rung_basis_header_and_stop_under(takeover: &Arc<dyn Takeover>) {
        let live = tempfile::tempdir().expect("this core's directory");
        let left = tempfile::tempdir().expect("where the stop leaves them");
        let next = tempfile::tempdir().expect("the next core's directory");
        let seal_of = |mind: MindId, slot: u32, end: u64| Seal { generation: 7, mind, slot, end, basis: "gene:1.0", header: header_of(mind, end as i32 - 1) };
        // a handle the ladder kept back views the slab: it is never unmapped, its points are lost, the handle reads on
        let mut viewed = stream(mapped_by(live.path(), takeover));
        let (gone, held_back) = (keep(&mut viewed, 2), keep(&mut viewed, 3));
        let refused = viewed.hand_over([Leaving { seal: seal_of(viewed.mind, 1, 200), rows: gone, content: KeptContent::Fresh }], left.path(), 7);
        assert!(refused.kept.is_empty());
        assert!(matches!(refused.lost.as_slice(), [Lost { points, why: KeptRefusal::Outlived { slab: 0 } }] if points.len() == 1 && points[0].slot == 1), "{:?}", refused.lost);
        assert_eq!(held_back.read(|rows| rows[0]), 3, "and that handle still reads its rows");
        drop(held_back);
        assert_eq!(std::fs::read_dir(left.path()).expect("read").count(), 0, "nothing of that slab was left for a start");

        let mut hers = stream(mapped_by(live.path(), takeover));
        let mind = hers.mind;
        let seal = |slot: u32, end: u64| seal_of(mind, slot, end);
        let (a, b) = (keep(&mut hers, 1), keep(&mut hers, 2));
        let done = hers.hand_over([Leaving { seal: seal(0, 100), rows: a, content: KeptContent::Fresh }, Leaving { seal: seal(1, 200), rows: b, content: KeptContent::Fresh }], left.path(), 7);
        assert!(done.lost.is_empty(), "every point was surrendered: {:?}", done.lost);
        assert_eq!(done.kept.len(), 2);
        assert_eq!(std::fs::read_dir(left.path()).expect("read").count(), 1, "one file, named for the stop");

        let start = || KeptSlabs::new(mind, mapped_by(next.path(), takeover), ROWS, 64);
        // another stop's generation names another file: nothing is found, the points are lost, none is invented
        let wrong_stop = start().restored(&done.kept, left.path(), 8);
        assert!(wrong_stop.points.is_empty());
        assert!(matches!(wrong_stop.lost.as_slice(), [Lost { why: KeptRefusal::File(_), .. }]));
        // a manifest that records another length for the slab is refused before the file is mapped or moved
        let longer = [KeptAt { slab_bytes: done.kept[0].slab_bytes + 1, ..done.kept[0] }, KeptAt { slab_bytes: done.kept[1].slab_bytes + 1, ..done.kept[1] }];
        let refused = start().restored(&longer, left.path(), 7);
        assert!(matches!(refused.lost.as_slice(), [Lost { why: KeptRefusal::Length { slab: 0, .. }, .. }]));
        // two points recorded over the same bytes: the slab is refused, and its file is still where the stop left it
        let twice = [done.kept[0], done.kept[0]];
        let refused = start().restored(&twice, left.path(), 7);
        assert!(matches!(refused.lost.as_slice(), [Lost { why: KeptRefusal::Slab(SlabRefusal::Taken(_)), .. }]));
        drop(refused);

        // a point recorded at another size than this context's points is refused before the file is taken over
        let odd = [KeptAt { place: Place { at: 0, len: ROWS / 2 }, ..done.kept[0] }];
        let refused = start().restored(&odd, left.path(), 7);
        assert!(matches!(refused.lost.as_slice(), [Lost { why: KeptRefusal::PointSize { slab: 0, .. }, .. }]));

        let mut restored = start();
        let back = restored.restored(&done.kept, left.path(), 7);
        assert!(back.lost.is_empty());
        // the same slab restored again into the stream that holds it live is refused, never mapped twice
        let again = restored.restored(&done.kept, left.path(), 7);
        assert!(again.points.is_empty());
        assert!(matches!(again.lost.as_slice(), [Lost { why: KeptRefusal::SlabLive { slab: 0 }, .. }]));
        let [point, other] = back.points.as_slice() else { panic!("test: both handed-over points are taken back") };
        assert!(other.rows.read(|rows| rows.iter().all(|byte| *byte == 2)) && other.claim(&seal(1, 200)).is_some());
        assert!(point.rows.read(|rows| rows.len() == ROWS && rows.iter().all(|byte| *byte == 1)), "her rows are where the stop recorded them");
        assert_eq!(point.claim(&seal(0, 100)), Some(point.rows.read(RowsDigest::of)), "the same values read back make the same seal, over her rows' own digest");
        let other_header = Seal { header: header_of(mind, 42), ..seal(0, 100) };
        let other_basis = Seal { basis: "", ..seal(0, 100) };
        let other_stop = Seal { generation: 8, ..seal(0, 100) };
        for (wrong, what) in [(seal(1, 100), "rung"), (seal(0, 101), "end"), (other_header, "header"), (other_basis, "basis"), (other_stop, "stop")] {
            assert!(point.claim(&wrong).is_none(), "identical rows under another {what} are not hers");
        }
        // this point's rung and end over the other point's digests: refused unread, so no later stop seals it
        let crossed = Restored { at: KeptAt { seal: other.at.seal, ..point.at }, rows: keep(&mut stream(KeptHome::Native), 0) };
        assert!(crossed.claim(&seal(0, 100)).is_none());
        drop(crossed);

        // another stream's point (its slab has the same number), and points sealed for another mind, owner or stop:
        // each is reported lost by name, none is recorded against this stream's file, and her own point still goes
        let mut mine = stream(mapped_by(live.path(), takeover));
        let mut theirs = stream(mapped_by(live.path(), takeover));
        let (own, foreign) = (keep(&mut mine, 5), keep(&mut theirs, 6));
        let (other_mind, other_stop, other_owner) = (keep(&mut mine, 7), keep(&mut mine, 8), keep(&mut mine, 9));
        let me = mine.mind;
        let wrong_owner = Seal { header: CheckpointHeader { owner: llama::PersonaOwner { persona: 1, epoch: 9 }, ..header(99) }, ..seal_of(me, 4, 100) }; // an owner that is not this mind's
        let mixed = mine.hand_over(
            [
                Leaving { seal: seal_of(me, 0, 100), rows: own, content: KeptContent::Fresh },
                Leaving { seal: seal_of(me, 1, 100), rows: foreign, content: KeptContent::Fresh },
                Leaving { seal: seal_of(theirs.mind, 2, 100), rows: other_mind, content: KeptContent::Fresh },
                Leaving { seal: Seal { generation: 8, ..seal_of(me, 3, 100) }, rows: other_stop, content: KeptContent::Fresh },
                Leaving { seal: wrong_owner, rows: other_owner, content: KeptContent::Fresh },
            ],
            left.path(),
            7,
        );
        assert!(matches!(mixed.kept.as_slice(), [KeptAt { slot: 0, .. }]), "{mixed:?}");
        let why = |slot: u32| mixed.lost.iter().find(|lost| lost.points.iter().any(|at| at.slot == slot)).map(|lost| &lost.why);
        assert!(matches!(why(1), Some(KeptRefusal::NotThisStream)));
        for slot in [2, 3, 4] {
            assert!(matches!(why(slot), Some(KeptRefusal::SealedElsewhere)), "slot {slot}");
        }
        assert_eq!(mixed.kept.len() + mixed.lost.iter().map(|lost| lost.points.len()).sum::<usize>(), 5, "every point surrendered is kept or lost");

        // host memory crosses no stop: its points are reported lost, never recorded
        let mut native = stream(KeptHome::Native);
        let rows = keep(&mut native, 9);
        let mind = native.mind;
        let none = native.hand_over([Leaving { seal: seal_of(mind, 0, 100), rows, content: KeptContent::Fresh }], left.path(), 7);
        assert!(none.kept.is_empty());
        assert!(matches!(none.lost.as_slice(), [Lost { why: KeptRefusal::NoFile, .. }]));
    }

    // what this catches (Codex, 2027-01-01): a stop that seals rows it did not read, blessing whatever a record
    // pointed at. Two points' places are exchanged between stops, so each record's digests name the other's bytes.
    // Neither is rewound before the next stop: that stop must carry the claims as claims (it reads no row), the start
    // after it must hold them as claims again, and the first rewind must refuse both from the bytes. A point that
    // was proved is sealed unread and proves again; rows altered in the file are refused at that rewind too.
    #[test]
    fn a_claim_carried_across_two_stops_is_never_blessed_until_its_bytes_prove_it() {
        for takeover in &takeovers() {
            a_claim_carried_across_two_stops_is_never_blessed_until_its_bytes_prove_it_under(takeover);
        }
    }

    fn a_claim_carried_across_two_stops_is_never_blessed_until_its_bytes_prove_it_under(takeover: &Arc<dyn Takeover>) {
        let dirs: [tempfile::TempDir; 5] = std::array::from_fn(|_| tempfile::tempdir().expect("a directory"));
        let [live, left, next, left_again, last] = &dirs;
        let mut hers = stream(mapped_by(live.path(), takeover));
        let mind = hers.mind;
        let seal = |generation: u64, slot: u32, end: u64| Seal { generation, mind, slot, end, basis: "gene:1.0", header: header_of(mind, end as i32 - 1) };
        let rows = [keep(&mut hers, 1), keep(&mut hers, 2), keep(&mut hers, 3)];
        let leaving = rows.into_iter().zip(0u32..).map(|(rows, slot)| Leaving { seal: seal(7, slot, 100 * (u64::from(slot) + 1)), rows, content: KeptContent::Fresh });
        let first = hers.hand_over(leaving, left.path(), 7);
        let at = |kept: &[KeptAt], slot: u32| kept.iter().find(|at| at.slot == slot).copied();
        let (Some(a), Some(b), Some(c)) = (at(&first.kept, 0), at(&first.kept, 1), at(&first.kept, 2)) else { panic!("test: three points cross the first stop: {:?}", first.lost) };
        // between the stops: a's record is made to name where b's rows lie, and b's where a's do; c is left as it was
        let exchanged = [KeptAt { slab: b.slab, slab_bytes: b.slab_bytes, place: b.place, ..a }, KeptAt { slab: a.slab, slab_bytes: a.slab_bytes, place: a.place, ..b }, c];

        let mut second = KeptSlabs::new(mind, mapped_by(next.path(), takeover), ROWS, 64);
        let back = second.restored(&exchanged, left.path(), 7);
        assert!(back.lost.is_empty(), "{:?}", back.lost);
        let mut leaving = Vec::new();
        for point in back.points {
            let (slot, end) = (point.at.slot, point.at.end);
            let Some(claimed) = point.claim(&seal(7, slot, end)) else { panic!("test: each record is whole under its own stop's seal") };
            assert!(point.claim(&seal(8, slot, end)).is_none(), "and under no other stop's");
            let mut content = KeptContent::Claimed(claimed);
            if slot == 2 {
                assert!(content.proved_by(&point.rows) && content == KeptContent::Known(claimed), "the untouched point proves at its rewind");
            }
            leaving.push(Leaving { seal: seal(8, slot, end), rows: point.rows, content });
        }
        let again = second.hand_over(leaving, left_again.path(), 8);
        assert_eq!(again.kept.len(), 3, "{:?}", again.lost);
        for then in &exchanged {
            let Some(now) = at(&again.kept, then.slot) else { panic!("test: slot {} crossed the second stop", then.slot) };
            let (KeptSeal::Rows { rows: now_rows, outer: now_outer }, KeptSeal::Rows { rows: then_rows, outer: then_outer }) = (now.seal, then.seal) else { panic!("test: this layout") };
            assert_eq!(now_rows, then_rows, "the second stop carried each rows digest as it was recorded, reading nothing");
            assert_ne!(now_outer, then_outer, "under its own generation's seal");
        }

        let mut third = KeptSlabs::new(mind, mapped_by(last.path(), takeover), ROWS, 64);
        let back = third.restored(&again.kept, left_again.path(), 8);
        assert!(back.lost.is_empty(), "{:?}", back.lost);
        for point in &back.points {
            let Some(claimed) = point.claim(&seal(8, point.at.slot, point.at.end)) else { panic!("test: the second stop's records are whole") };
            let mut content = KeptContent::Claimed(claimed);
            let proved = content.proved_by(&point.rows);
            assert_eq!(proved, point.at.slot == 2, "slot {}: exchanged rows are refused at the first rewind, two stops later", point.at.slot);
            assert_eq!(content, if proved { KeptContent::Known(claimed) } else { KeptContent::Claimed(claimed) }, "a refused claim is never promoted");
        }
    }

    // what this catches: a point a stop of the first layout left coming back unread (its one digest cannot be held as
    // a claim), accepted under another rung, or lost when its rows are hers; and a conversion that writes, which a
    // core dying mid-way would leave half done. It reads and returns: what that stop left is as it was.
    #[test]
    fn a_point_of_the_first_layout_is_read_once_and_known_or_lost() {
        for takeover in &takeovers() {
            a_point_of_the_first_layout_is_read_once_and_known_or_lost_under(takeover);
        }
    }

    fn a_point_of_the_first_layout_is_read_once_and_known_or_lost_under(takeover: &Arc<dyn Takeover>) {
        let (live, left, next) = (tempfile::tempdir().expect("live"), tempfile::tempdir().expect("left"), tempfile::tempdir().expect("next"));
        let mut hers = stream(mapped_by(live.path(), takeover));
        let mind = hers.mind;
        let seal = |slot: u32| Seal { generation: 7, mind, slot, end: 100, basis: "gene:1.0", header: header_of(mind, 99) };
        let rows = keep(&mut hers, 4);
        let first_digest = rows.read(|bytes| seal(0).first_digest(bytes));
        let done = hers.hand_over([Leaving { seal: seal(0), rows, content: KeptContent::Fresh }], left.path(), 7);
        let [at] = done.kept.as_slice() else { panic!("test: the point crosses: {:?}", done.lost) };
        let old = [KeptAt { seal: KeptSeal::First(first_digest), ..*at }]; // as the stop before this layout recorded it
        let mut start = KeptSlabs::new(mind, mapped_by(next.path(), takeover), ROWS, 64);
        let back = start.restored(&old, left.path(), 7);
        let [point] = back.points.as_slice() else { panic!("test: the point is taken back: {:?}", back.lost) };
        assert!(point.claim(&seal(0)).is_none(), "one digest over everything is no claim to carry unread");
        assert!(point.converted(&seal(1)).is_none(), "her rows under another rung are not that point");
        assert_eq!(point.converted(&seal(0)), Some(point.rows.read(RowsDigest::of)), "read once, known from the bytes");
        assert_eq!(point.at, old[0], "and nothing of what that stop recorded was rewritten");
        // this core dies here, after converting and before any stop of its own (its points and slabs go with it):
        // the stop's file is where it was, under every takeover, and the point converts again
        drop(back);
        drop(start);
        let after = tempfile::tempdir().expect("the start after the death");
        let found = KeptSlabs::new(mind, mapped_by(after.path(), takeover), ROWS, 64).restored(&old, left.path(), 7);
        let [again] = found.points.as_slice() else { panic!("test: the stop's generation is whole after a core died on it: {:?}", found.lost) };
        assert_eq!(again.converted(&seal(0)), Some(again.rows.read(RowsDigest::of)));
        let now = Restored { at: *at, rows: keep(&mut stream(KeptHome::Native), 4) };
        assert!(now.converted(&seal(0)).is_none() && now.claim(&seal(0)).is_some(), "a point of this layout is claimed, never converted");
    }

    // what this catches (Codex on #6797 and card 6be564b2): a start that takes a stop's slab files in a way a dying core
    // carries off or changes. The core is interrupted after taking a slab back, after every one, after live use (a
    // restored point dropped and a new one kept, which must not land in the bytes a stop published), and as a stop
    // that named its files for the next generation but never published its manifest; it is reopened each time. After
    // each, a fresh start from the SAME manifest finds every recorded point, and each one's bytes prove its claim.
    #[test]
    fn a_stops_kept_points_outlive_every_death_of_the_core_that_took_them() {
        for takeover in &takeovers() {
            a_stops_kept_points_outlive_every_death_under(takeover);
        }
    }

    // what this catches (Codex on #6797): a stop's slab adopted on a drive that gives a file no second name. The next
    // stop could not name it for its own generation and its points would be lost there; instead the start refuses
    // them by name, views nothing, and leaves the stop's file as the manifest names it.
    #[test]
    fn a_drive_without_second_names_refuses_a_stops_slab_before_adopting_it() {
        let (first, left, next) = (tempfile::tempdir().expect("the first core"), tempfile::tempdir().expect("the store"), tempfile::tempdir().expect("the next core"));
        let mut hers = stream(mapped(first.path()));
        let mind = hers.mind;
        let seal = Seal { generation: 7, mind, slot: 0, end: 100, basis: "gene:1.0", header: header_of(mind, 99) };
        let rows = keep(&mut hers, 1);
        let stop = hers.hand_over([Leaving { seal, rows, content: KeptContent::Fresh }], left.path(), 7);
        assert!(stop.lost.is_empty() && stop.kept.len() == 1, "{:?}", stop.lost);
        let regions: Arc<dyn continuum_blocks::Regions> = Arc::new(continuum_blocks::fixtures::Pages(TierKind::Ram));
        let no_links: Arc<dyn Takeover> = Arc::new(super::super::kv_home::Granted { regions, links: false });
        let mut starting = KeptSlabs::new(mind, mapped_by(next.path(), &no_links), ROWS, 64);
        let taken = starting.restored(&stop.kept, left.path(), 7);
        assert!(taken.points.is_empty(), "nothing of the stop's is viewed");
        assert!(matches!(taken.lost.as_slice(), [lost] if matches!(lost.why, KeptRefusal::NoLinks) && lost.points.len() == 1), "refused by name: {:?}", taken.lost);
        assert_eq!(std::fs::read_dir(next.path()).expect("listed").count(), 0, "and nothing was made in this core's directory");
        // the stop's file is as it was: a core on a drive that links takes it back whole
        let (again, links) = (tempfile::tempdir().expect("a later core"), takeovers());
        let mut later = KeptSlabs::new(mind, mapped_by(again.path(), &links[0]), ROWS, 64);
        let back = later.restored(&stop.kept, left.path(), 7);
        assert!(back.lost.is_empty() && back.points.len() == 1, "{:?}", back.lost);
    }

    fn a_stops_kept_points_outlive_every_death_under(takeover: &Arc<dyn Takeover>) {
        let (first, left) = (tempfile::tempdir().expect("the first core's directory"), tempfile::tempdir().expect("the store"));
        let mut hers = stream(mapped_by(first.path(), takeover));
        let mind = hers.mind;
        let seal = |generation: u64, slot: u32| Seal { generation, mind, slot, end: 100 + u64::from(slot), basis: "gene:1.0", header: header_of(mind, 99 + slot as i32) };
        let (a, b, c) = (keep(&mut hers, 1), keep(&mut hers, 2), keep(&mut hers, 3));
        let leaving = [(0, a), (1, b), (2, c)].map(|(slot, rows)| Leaving { seal: seal(7, slot), rows, content: KeptContent::Fresh });
        let stop = hers.hand_over(leaving, left.path(), 7);
        assert!(stop.lost.is_empty() && stop.kept.len() == 3, "{:?}", stop.lost);
        let whole = |taken: &TakenBack, why: &str| {
            assert!(taken.lost.is_empty() && taken.points.len() == 3, "{why}: {:?}", taken.lost);
            for point in &taken.points {
                let claimed = point.claim(&seal(7, point.at.slot));
                assert!(claimed.is_some_and(|claimed| KeptContent::Claimed(claimed).proved_by(&point.rows)), "{why}: slot {} no longer proves", point.at.slot);
            }
        };
        // the core dies with every slab taken back (one slab here: after the first and after every one are the same
        // moment), holding its points: nothing of it is dropped, as nothing of a dead process is
        let died = tempfile::tempdir().expect("a core that dies");
        let mut dying = KeptSlabs::new(mind, mapped_by(died.path(), takeover), ROWS, 64);
        let taken = dying.restored(&stop.kept, left.path(), 7);
        whole(&taken, "the start itself");
        std::mem::forget((dying, taken));

        // reopened; this one lives a while: it drops a restored point and keeps a new one, then dies
        let used = tempfile::tempdir().expect("a core that runs, then dies");
        let mut running = KeptSlabs::new(mind, mapped_by(used.path(), takeover), ROWS, 64);
        let mut taken = running.restored(&stop.kept, left.path(), 7);
        whole(&taken, "after a core died holding every slab");
        let dropped = taken.points.swap_remove(1);
        let (was_in, was_at) = (dropped.at.slab, dropped.at.place);
        drop(dropped);
        let new = keep(&mut running, 9);
        std::mem::forget((running, taken, new));

        // reopened again, and stopped: its files carry the next generation's names, and it dies before a manifest
        let stopped = tempfile::tempdir().expect("a core whose stop is never published");
        let mut stopping = KeptSlabs::new(mind, mapped_by(stopped.path(), takeover), ROWS, 64);
        let taken = stopping.restored(&stop.kept, left.path(), 7);
        whole(&taken, "after a core dropped a restored point and kept a new one");
        let at_the_dropped = taken.points.iter().find(|point| point.at.slab == was_in && point.at.place == was_at);
        assert!(at_the_dropped.is_some_and(|point| point.rows.read(|rows| rows.iter().all(|byte| *byte == 2))), "a new point was written over a published one");
        let leaving = taken.points.into_iter().map(|point| Leaving { seal: seal(8, point.at.slot), content: KeptContent::Fresh, rows: point.rows });
        let unpublished = stopping.hand_over(leaving, left.path(), 8);
        assert!(unpublished.lost.is_empty() && unpublished.kept.len() == 3, "{:?}", unpublished.lost);
        drop(stopping);

        // the manifest of stop 7 is still the published one, and it is whole
        let again = tempfile::tempdir().expect("the start after the unpublished stop");
        let mut last = KeptSlabs::new(mind, mapped_by(again.path(), takeover), ROWS, 64);
        whole(&last.restored(&stop.kept, left.path(), 7), "after a stop that never published");
        // and had stop 8 published, its own record would have been whole too
        let next = tempfile::tempdir().expect("the start stop 8 would have had");
        let published = KeptSlabs::new(mind, mapped_by(next.path(), takeover), ROWS, 64).restored(&unpublished.kept, left.path(), 8);
        assert!(published.lost.is_empty() && published.points.len() == 3, "{:?}", published.lost);
        assert!(published.points.iter().all(|point| point.claim(&seal(8, point.at.slot)).is_some_and(|claimed| KeptContent::Claimed(claimed).proved_by(&point.rows))));
    }

    // what this catches: a working slab's file (four parts), a staging file, a companion record or an altered number
    // read as a sealed slab, which a store sweep would then delete; or a sealed name this owner writes not read back.
    #[test]
    fn only_the_name_a_stop_writes_is_a_sealed_slab() {
        let mind = MindId { persona: PersonaId(uuid::Uuid::from_u128(7)), epoch: Epoch(3) };
        let name = kept_name(mind, 12055516806068149887, 5);
        assert_eq!(SealedName::parse(&name), Some(SealedName { persona: mind.persona.0, epoch: 3, generation: 12055516806068149887, slab: 5 }));
        for not_sealed in [live_name(mind, 5), format!("{name}.tmp"), format!("{}.3.kept.07.5", mind.persona.0), format!("{}.0000000000000001.40.ckp.kept", mind.persona.0), format!("x.3.kept.7.5")] {
            assert_eq!(SealedName::parse(&not_sealed), None, "{not_sealed}");
        }
    }
}
