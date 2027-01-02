//! Where a mind's KV storage lives (UNIFIED-PAGING.md, "One kind of block"). On every node each mind's KV
//! is a block of the block layer over her own mapped file, sparse and sized to her whole window, charged once.
//! Where the device views host memory the stream views it while she is bound and no byte is copied; where it
//! cannot (a discrete GPU) it is her rows' home on the host and a move copies rows between it and the stream.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use continuum_blocks::{Backing, Block, Region, TierKind};
use continuum_persona_engine::persona::MindId;

pub use takeover::KvCopied;
pub(super) use takeover::{KvFile, Takeover, TakeoverRefusal, Use};
#[cfg(test)]
pub(super) use takeover::{Clones, Granted};

#[path = "takeover.rs"]
mod takeover;

/// Whole pages of every platform the block is mapped on: 16 KiB on Apple silicon, 64 KiB the Windows
/// allocation granularity.
const MAPPING_GRANULE: usize = 64 * 1024;

/// Where the tier keeps each mind's KV storage, chosen by the node.
#[derive(Debug)]
pub enum KvHome {
    /// Each mind's KV is a block over her own file in this instance's directory, under its lease (other copies
    /// of us on the node never map there), on every device. Where the device cannot view host memory (a discrete
    /// GPU), while bound her rows live in the stream's own memory, the one physical backing the context already
    /// holds, and they copy between it and her file. No mind ever holds device memory of her own for her life (the
    /// 5090, 2026-11-27: every resumed mind's stream-sized reservation beside the stream's own oversubscribed the
    /// card), nor a private host buffer beside her file (the 5090, 2026-12-07: the fork's doubling parked rows,
    /// on no ledger, behind five host guards).
    Mapped(LiveFiles),
    /// The fork's own memory, moved by copy (a context that is not the Core's shape; examples).
    Native,
}

/// This core's own directory of minds' live KV files, and how a restored mind takes over the file the last stop left,
/// which its filesystem decides once, here ([`takeover`]).
#[derive(Debug)]
pub struct LiveFiles {
    instance: continuum_blocks::Instance,
    takeover: std::sync::Arc<dyn Takeover>,
}

impl LiveFiles {
    /// Over `instance`'s directory, held under its lease while this lives. `regions` is the node's grant owner: where
    /// the filesystem makes no clones, a restored mind's own copy of her KV file holds its bytes on the drive there.
    pub fn over(instance: continuum_blocks::Instance, regions: std::sync::Arc<dyn continuum_blocks::Regions>) -> io::Result<Self> {
        let takeover = takeover::on(instance.dir(), regions)?;
        continuum_base::probe!(class = "persona.kv_home.takeover", dir = %instance.dir().display(), by = ?takeover, "how a restored mind takes over the file the last stop left");
        Ok(Self { instance, takeover })
    }

    pub fn dir(&self) -> &Path {
        self.instance.dir()
    }

    /// How a file a stop left is taken over here: the one adapter for every file of a mind's (her KV, her kept points).
    pub(super) fn takeover(&self) -> std::sync::Arc<dyn Takeover> {
        std::sync::Arc::clone(&self.takeover)
    }

    /// `mind`'s KV file here.
    pub(super) fn file(&self, mind: MindId) -> PathBuf {
        self.dir().join(format!("{}.{}.kv", mind.persona.0, mind.epoch.0))
    }
}

/// A mind's KV memory, held beside her fork blocks and dropped after them.
pub(super) enum KvMemory {
    Native,
    /// Her mapped file. The block is declared first so it drops first: Windows refuses to delete a mapped file.
    Mapped { block: Option<Block<MindId>>, file: KvFile },
}

impl KvMemory {
    /// Whether she has storage of her own the stream can view.
    pub(super) fn held(&self) -> bool {
        matches!(self, Self::Mapped { .. })
    }

    /// The bytes a mapping takes for `bytes` of storage: whole pages. `None` when that is past `usize`.
    pub(super) fn mapped_len(bytes: usize) -> Option<usize> {
        bytes.div_ceil(MAPPING_GRANULE).checked_mul(MAPPING_GRANULE)
    }

    /// A block over a new file at `path`, `bytes` rounded to whole pages, for `mind`; this core's.
    pub(super) fn mapped(mind: MindId, path: PathBuf, bytes: usize) -> io::Result<(Self, NonNull<u8>, usize)> {
        let len = Self::mapped_len(bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "her storage's mapping is past what this node can address"))?;
        let region = Region::mapped(TierKind::Unified, &path, len).map_err(|refused| io::Error::other(refused.to_string()))?; // cold: refusal path of a mapping
        let at = region.as_ptr();
        Ok((Self::Mapped { block: Some(Block::new(mind, region)), file: KvFile::ours(path) }, at, len))
    }

    /// Her memory over this core's own file of what the last stop left at `kept`, in `home`: the stop's file is only
    /// read, so a refused restore, or a core that dies with her, leaves it where the manifest names it. A file that is
    /// not exactly the length `bytes` of storage maps (another layout, a torn one) is refused before it is taken.
    pub(super) fn restored(mind: MindId, kept: &Path, home: &LiveFiles, bytes: usize) -> Result<(Self, NonNull<u8>, usize), TakeoverRefusal> {
        let len = Self::mapped_len(bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "her storage's mapping is past what this node can address"))?;
        let found = std::fs::metadata(kept)?.len();
        if found != len as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} holds {found} bytes, her storage maps {len}", kept.display())).into());
        }
        let file = home.takeover.open(kept, &home.file(mind), Use::Written { len })?;
        let region = Region::opened(TierKind::Unified, continuum_blocks::MappedRegion::open_exact(file.path(), len)?);
        let at = region.as_ptr();
        Ok((Self::Mapped { block: Some(Block::new(mind, region)), file }, at, len))
    }

    /// What taking her file over cost, where it was copied (`takeover::KvCopied`).
    pub(super) fn copied(&self) -> Option<KvCopied> {
        match self {
            Self::Mapped { file, .. } => file.copied(),
            Self::Native => None,
        }
    }

    /// Hand her file to the next start at `to`: every dirty page written and the file synced, the
    /// mapping dropped (Windows refuses to rename a file mapped here), then one durable rename. The
    /// caller has released the fork's view of it. `None` when her storage is no file of hers; otherwise what
    /// the two stages cost, since a stop's time is its stages' (the M5's stop of 2027-01-02 02:05Z spent 34.7 s
    /// of 52 s handing 50 streams' blocks over, and nothing said where).
    pub(super) fn hand_over(&mut self, to: &Path) -> io::Result<Option<KvHandedOver>> {
        let Self::Mapped { block, file } = self else { return Ok(None) };
        // writing her dirty pages and giving the mapping up are timed apart: together they were 29.1 s of the
        // 36.3 s fifty streams' blocks took (the M5's stop of 2027-01-02 03:53Z), while a flush of 256 MB of dirty
        // pages on this drive measured 45 ms
        let flushing = std::time::Instant::now();
        let held = block.take();
        if let Some(Backing::Mapped(map)) = held.as_ref().map(|held| held.region().backing()) {
            map.flush()?;
        }
        let flush = flushing.elapsed();
        let unmapping = std::time::Instant::now();
        drop(held);
        let unmap = unmapping.elapsed();
        let placing = std::time::Instant::now();
        file.hand_over(to)?;
        Ok(Some(KvHandedOver { flush, unmap, place: placing.elapsed() }))
    }
}

/// What handing a mind's mapped KV file over cost: writing its dirty pages, giving its mapping up, then syncing and naming
/// the file.
#[derive(Debug, Clone, Copy)]
pub struct KvHandedOver {
    pub flush: std::time::Duration,
    pub unmap: std::time::Duration,
    pub place: std::time::Duration,
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_engine::persona::{Epoch, PersonaId};

    use std::sync::Arc;

    use continuum_blocks::fixtures::{Drive, Pages};

    fn home(root: &Path, name: &str, takeover: &Arc<dyn Takeover>) -> LiveFiles {
        let (instance, _) = continuum_blocks::Instance::join(&root.join("live"), name).expect("joined");
        LiveFiles { instance, takeover: Arc::clone(takeover) }
    }

    fn granted(regions: Arc<dyn continuum_blocks::Regions>) -> Arc<dyn Takeover> {
        Arc::new(Granted { regions, links: true })
    }

    fn write(to: NonNull<u8>, byte: u8) {
        unsafe { to.as_ptr().write(byte) } // SAFETY: the mapping's first byte, held by the caller's memory
    }

    fn first_byte(of: &Path) -> u8 {
        std::fs::read(of).expect("read")[0]
    }

    // what this catches (Codex on #6797 and card 6be564b2: the move that took her KV file before anything of hers was
    // verified, after which a core that died left her cold): a takeover that loses, moves or changes what a stop left.
    // The core is interrupted after taking her file, after writing through its mapping, and as a stop that named its
    // file for the next generation without a published manifest, and is reopened each time: what the manifest names is
    // there, byte for byte, after each. Every adapter keeps this one contract; none is excused from it.
    fn what_a_stop_left_outlives_every_death(takeover: &Arc<dyn Takeover>) {
        let root = tempfile::tempdir().expect("a directory");
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        let kept = root.path().join("kept");
        let first = home(root.path(), "first", takeover);
        let (mut hers, bytes, len) = KvMemory::mapped(mind, first.file(mind), MAPPING_GRANULE).expect("mapped");
        write(bytes, 1);
        assert!(hers.hand_over(&kept).expect("handed over").is_some());

        // refused before and after it is opened: her file is where the manifest names it
        let refusing = home(root.path(), "refusing", takeover);
        assert!(KvMemory::restored(mind, &kept, &refusing, len * 2).is_err(), "another length is refused");
        drop(KvMemory::restored(mind, &kept, &refusing, len).expect("restored, then refused by its record"));
        assert!(!refusing.file(mind).exists(), "a refused restore leaves nothing of hers in this core's directory");
        assert_eq!(first_byte(&kept), 1);

        // the core dies holding her file, having written nothing
        let taking = home(root.path(), "taking", takeover);
        std::mem::forget(KvMemory::restored(mind, &kept, &taking, len).expect("restored"));
        drop(taking);
        assert_eq!(first_byte(&kept), 1, "a core that died after taking her file left the stop's as it was");

        // reopened: it writes through the mapping, then dies
        let writing = home(root.path(), "writing", takeover);
        let (dead, bytes, _) = KvMemory::restored(mind, &kept, &writing, len).expect("restored again");
        assert_eq!(unsafe { bytes.as_ptr().read() }, 1); // SAFETY: as in `write`
        write(bytes, 2);
        std::mem::forget(dead);
        drop(writing);
        assert_eq!(first_byte(&kept), 1, "what the dead core wrote is not in the stop's file");

        // reopened again: it writes, and its stop names her file for the next generation; no manifest follows
        let stopping = home(root.path(), "stopping", takeover);
        let (mut hers, bytes, _) = KvMemory::restored(mind, &kept, &stopping, len).expect("restored a third time");
        assert_eq!(unsafe { bytes.as_ptr().read() }, 1, "what the stop wrote, never what a dead core did"); // SAFETY: as above
        write(bytes, 3);
        let next = root.path().join("kept.2");
        assert!(hers.hand_over(&next).expect("handed over").is_some());
        drop((hers, stopping));
        assert_eq!((first_byte(&kept), first_byte(&next)), (1, 3), "the last generation stands until a manifest drops it");
        let after = home(root.path(), "after", takeover);
        let (_hers, bytes, _) = KvMemory::restored(mind, &kept, &after, len).expect("the published generation, once more");
        assert_eq!(unsafe { bytes.as_ptr().read() }, 1); // SAFETY: as above
    }

    #[test]
    fn a_copied_file_leaves_the_stops_whole() {
        what_a_stop_left_outlives_every_death(&granted(Arc::new(Pages(TierKind::Ram))));
    }

    #[test]
    fn a_cloned_file_leaves_the_stops_whole() {
        let dir = tempfile::tempdir().expect("a directory");
        if continuum_host::cow_clone::clones_files(dir.path()).expect("answered") {
            what_a_stop_left_outlives_every_death(&(Arc::new(Clones) as Arc<dyn Takeover>));
        }
    }

    // what this catches: a copy made with no grant or past one, a grant kept by a takeover that failed or by a file
    // that is gone or handed to the store (charged twice from then on), and a refusal that touches the stop's file.
    #[test]
    fn a_copy_holds_a_grant_for_what_is_written_and_a_refusal_copies_nothing() {
        let root = tempfile::tempdir().expect("a directory");
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        let kept = root.path().join("kept");
        let unbounded = granted(Arc::new(Pages(TierKind::Ram)));
        let first = home(root.path(), "first", &unbounded);
        let (mut hers, bytes, len) = KvMemory::mapped(mind, first.file(mind), 1024 * MAPPING_GRANULE).expect("mapped"); // large enough that the drive keeps its untouched part as a hole (APFS reported a 256 KiB file as written end to end)
        write(bytes, 1);
        assert!(hers.hand_over(&kept).expect("handed over").is_some());
        let written = continuum_blocks::MappedRegion::written_bytes(&kept, len).expect("what the drive holds") as usize;
        assert!(written > 0 && written < len, "her file is sparse: {written} of {len}");

        // no room for what is written: refused by name, nothing copied, nothing held, the stop's file as it was
        let short = Arc::new(Drive::with_room(written - 1));
        let tight = home(root.path(), "tight", &granted(Arc::clone(&short) as Arc<dyn continuum_blocks::Regions>));
        assert!(matches!(KvMemory::restored(mind, &kept, &tight, len), Err(TakeoverRefusal::NoGrant { bytes }) if bytes == written as u64));
        assert!(!tight.file(mind).exists() && short.left() == written - 1 && first_byte(&kept) == 1);

        // room: the grant is for the written bytes, never the file's length, and held while her copy is
        let drive = Arc::new(Drive::with_room(len));
        let roomy = home(root.path(), "roomy", &granted(Arc::clone(&drive) as Arc<dyn continuum_blocks::Regions>));
        let copied = KvMemory::restored(mind, &kept, &roomy, len).expect("restored");
        assert_eq!(drive.left(), len - written);
        assert_eq!(copied.0.copied().map(|cost| cost.bytes), Some(written as u64), "the copy reports the bytes it put on the drive");
        // a second takeover of her in the same core finds her live name taken: the copy fails, and its grant goes back
        assert!(matches!(KvMemory::restored(mind, &kept, &roomy, len), Err(TakeoverRefusal::File(_))));
        assert_eq!(drive.left(), len - written, "a failed copy holds nothing");
        assert!(roomy.file(mind).exists(), "and the copy it found is not removed");
        drop(copied);
        assert!(!roomy.file(mind).exists() && drive.left() == len, "her copy gone, its grant is back");
        // the drive fills inside the copy despite the grant (Codex on #6797: at the same byte every run): what the copy
        // made is removed, its grant goes back, the stop's file is as it was, and with room again she is restored
        continuum_host::durable::fault_injection::with_copy_room(1, || {
            assert!(matches!(KvMemory::restored(mind, &kept, &roomy, len), Err(TakeoverRefusal::File(why)) if why.kind() == io::ErrorKind::StorageFull));
        });
        assert!(!roomy.file(mind).exists() && drive.left() == len && first_byte(&kept) == 1, "a copy the drive stopped left nothing and held nothing");
        // handed to the store at a stop, the copy is a generation's file and holds no grant
        let (mut hers, _, _) = KvMemory::restored(mind, &kept, &roomy, len).expect("restored");
        assert!(hers.hand_over(&root.path().join("kept.2")).expect("handed over").is_some());
        assert_eq!(drive.left(), len);
        assert_eq!(first_byte(&kept), 1);
    }
}
