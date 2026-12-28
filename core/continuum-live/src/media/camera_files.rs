//! The files a camera's frames live in, made by the core and filled by its producer (card eac427a2).
//!
//! New root in this crate, and why: the bridge used to make them, so their bytes on the drive were nobody's claim (the
//! 5090's drive filled and its core died, 2026-12-28). The files, their claims and their readers are `continuum_blocks`'
//! and `continuum_frame_block`'s; this makes the two a camera needs together, or neither.

use std::path::Path;

use continuum_blocks::{Instance, RegionRefusal, Regions};
use continuum_frame::{Generation, LumaGeometry, SourceId};
use continuum_frame_block::luma::AnnouncedLuma;
use continuum_frame_block::{Announced, NewBlock, Release, RingError};

use super::frame_block::{LumaReader, Reader};

/// What a camera's producer needs room for.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub source: SourceId,
    pub generation: Generation,
    pub slot_len: u64,
    pub slots: u8,
    pub ring: LumaGeometry,
}

/// The next generation of files on this node: no two of this process share one, whichever bridge fills them.
pub fn next_generation() -> Generation {
    static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    Generation(LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed).wrapping_add(1))
}

/// This core's own place for camera names. What cores and bridges that are gone left there is removed.
pub fn place() -> std::io::Result<Instance> {
    let home = continuum_base::home::continuum_home().map_err(std::io::Error::other)?;
    let (place, gone) = Instance::join(&continuum_base::home::frames_under(&home), &uuid::Uuid::new_v4().simple().to_string())?;
    continuum_base::probe!(class = "live.camera.place", dir = %place.dir().display(), gone = gone.instances, bytes = gone.bytes, left = gone.skipped,
        "where this connection's camera files are named");
    Ok(place)
}

/// Why a camera has no files. Nothing of them is left.
#[derive(Debug, thiserror::Error)]
pub enum Unmade {
    #[error("a camera's files: {0}")]
    File(#[from] std::io::Error),
    #[error(transparent)]
    Ring(#[from] RingError),
    #[error("a camera's files have no room: {0}")]
    Refused(#[from] RegionRefusal),
}

/// A camera's block and luma ring: read here, and to be filled by the producer told of `block` and `ring`.
pub struct CameraFiles {
    pub reader: Reader,
    pub luma: LumaReader,
    pub block: Announced,
    pub ring: AnnouncedLuma,
    /// Until the producer has them mapped. Readers and producer keep the files without their names.
    pub names: Names,
}

/// Make both files in `place`, their bytes claimed on the drive and in memory before a producer can write one. They are
/// this generation's alone: `place` is this run's, and a generation it already has is refused.
pub fn make(place: &Instance, regions: &dyn Regions, wanted: Wanted, released: impl Fn(Release) + Send + Sync + 'static) -> Result<CameraFiles, Unmade> {
    let Wanted { source, generation, slot_len, slots, ring: geometry } = wanted;
    let names = Names::new(place.dir(), generation)?; // dropped by any refusal below, after the regions made in it
    let new = NewBlock { path: names.0.join("frames"), source, generation, slot_len, slots };
    let len = new.len()?;
    let block = Announced { path: new.path, len: len as u64, slot_len, slots, source, generation };
    let ring = AnnouncedLuma { path: names.0.join("luma"), source, generation, geometry };
    let reader = Reader::over(regions.create_named(&block.path, len)?, &block, released);
    let luma = LumaReader::over(regions.create_named(&ring.path, ring.len()?)?, &ring)?;
    Ok(CameraFiles { reader, luma, block, ring, names })
}

/// The directory a camera's files are named in. Dropping it takes the names away; who has them mapped keeps them.
#[derive(Debug)]
pub struct Names(std::path::PathBuf);

impl Names {
    fn new(place: &Path, generation: Generation) -> std::io::Result<Self> {
        let dir = place.join(generation.0.to_string());
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for Names {
    fn drop(&mut self) {
        if let Err(why) = std::fs::remove_dir_all(&self.0) {
            continuum_base::probe!(class = "live.camera.names_left", dir = %self.0.display(), why = %why,
                "a camera's file names could not be removed: the next core to start removes them with this one's place");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_blocks::fixtures::Pages;
    use continuum_blocks::{Region, TierKind};
    use std::num::NonZeroU16;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    type Checked = Result<(), Box<dyn std::error::Error>>;

    /// What one region holds on the board: counted while it lives.
    struct Counted(Arc<AtomicUsize>);
    impl continuum_blocks::Claim for Counted {
        fn reserve(&mut self, _: continuum_blocks::Placement) -> Result<(), continuum_blocks::ClaimRefused> {
            Ok(())
        }
        fn moved(&mut self, _: continuum_blocks::Placement) {}
        fn unreserved(&mut self, _: continuum_blocks::Placement) {}
    }
    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// A board with room for `room` files at once.
    struct Board {
        room: usize,
        held: Arc<AtomicUsize>,
    }
    impl Regions for Board {
        fn region(&self, bytes: usize) -> Result<Region, RegionRefusal> {
            Pages(TierKind::Ram).region(bytes)
        }
        fn create_named(&self, path: &Path, bytes: usize) -> Result<Region, RegionRefusal> {
            if self.held.load(Ordering::Relaxed) == self.room {
                return Err(RegionRefusal::NoRoom { bytes, tier: TierKind::Flash });
            }
            let region = Pages(TierKind::Ram).create_named(path, bytes)?;
            self.held.fetch_add(1, Ordering::Relaxed);
            Ok(region.claimed(Box::new(Counted(Arc::clone(&self.held)))))
        }
        fn opened(&self, mapping: continuum_blocks::MappedRegion) -> Result<Region, RegionRefusal> {
            Pages(TierKind::Ram).opened(mapping)
        }
        fn held(&self, bytes: usize) -> Result<continuum_blocks::Hold, RegionRefusal> {
            Pages(TierKind::Ram).held(bytes)
        }
    }

    fn wanted(generation: u32) -> Result<Wanted, &'static str> {
        let side = |n| NonZeroU16::new(n).ok_or("a size");
        let ring = LumaGeometry { width: side(8)?, height: side(6)?, slots: side(4)? };
        Ok(Wanted { source: SourceId(7), generation: Generation(generation), slot_len: 4096, slots: 3, ring })
    }

    fn named(place: &Instance) -> std::io::Result<usize> {
        Ok(std::fs::read_dir(place.dir())?.count())
    }

    // what this catches: a camera left with one of its two files, claimed or named, when there is no room for the other
    // (Codex on eac427a2), and the refusal not saying what was short and by how much.
    #[test]
    fn a_camera_has_both_files_or_none_and_the_refusal_says_what_was_short() -> Checked {
        let root = tempfile::tempdir()?;
        let (place, _) = Instance::join(root.path(), "core")?;
        for room in [0, 1] {
            let board = Board { room, held: Arc::default() };
            let Err(Unmade::Refused(RegionRefusal::NoRoom { bytes, tier: TierKind::Flash })) = make(&place, &board, wanted(1)?, |_| {}) else {
                return Err("room for less than both files".into());
            };
            assert!(bytes > 0);
            assert_eq!((board.held.load(Ordering::Relaxed), named(&place)?), (0, 0), "with room for {room}");
        }
        let board = Board { room: 2, held: Arc::default() };
        let made = make(&place, &board, wanted(1)?, |_| {})?;
        assert!(matches!(make(&place, &board, wanted(1)?, |_| {}), Err(Unmade::File(taken)) if taken.kind() == std::io::ErrorKind::AlreadyExists), "a generation is made once");
        assert_eq!(named(&place)?, 1, "and that refusal took nothing of the first");
        drop(made);
        assert_eq!((board.held.load(Ordering::Relaxed), named(&place)?), (0, 0));
        Ok(())
    }

    // what this catches: a file whose name went before its producer, or a reader, was done with it.
    #[test]
    fn a_producer_that_has_them_mapped_and_a_reader_outlive_the_names() -> Checked {
        let root = tempfile::tempdir()?;
        let (place, _) = Instance::join(root.path(), "core")?;
        let board = Board { room: 2, held: Arc::default() };
        let CameraFiles { reader, luma, block, ring, names } = make(&place, &board, wanted(2)?, |_| {})?;
        let _frames = continuum_frame_block::Writer::fill(block)?;
        let mut notes = continuum_frame_block::luma::LumaWriter::fill(ring)?;
        drop(names);
        assert_eq!(named(&place)?, 0);
        let entry = continuum_frame::LumaEntry { seq: continuum_frame::CaptureSeq(1), captured_at: continuum_frame::CaptureTime(5), full_frame: false };
        let note = notes.push(entry, |y| y.fill(9))?;
        assert_eq!(luma.hold(note).ok_or("the entry")?.luma(), [9; 48]);
        drop(reader);
        assert_eq!(board.held.load(Ordering::Relaxed), 1, "the ring's claim is its own");
        drop(luma);
        assert_eq!(board.held.load(Ordering::Relaxed), 0);
        Ok(())
    }
}
