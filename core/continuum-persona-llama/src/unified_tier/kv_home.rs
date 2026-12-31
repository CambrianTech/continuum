//! Where a mind's KV storage lives (UNIFIED-PAGING.md, "One kind of block"). On every node each mind's KV
//! is a block of the block layer over her own mapped file, sparse and sized to her whole window, charged once.
//! Where the device views host memory the stream views it while she is bound and no byte is copied; where it
//! cannot (a discrete GPU) it is her rows' home on the host and a move copies rows between it and the stream.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use continuum_blocks::{Backing, Block, Region, TierKind};
use continuum_persona_engine::persona::MindId;

pub(super) use takeover::{KvFile, Takeover};
#[cfg(test)]
pub(super) use takeover::on as takeover_on;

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
    takeover: &'static dyn Takeover,
}

impl LiveFiles {
    /// Over `instance`'s directory, held under its lease while this lives.
    pub fn over(instance: continuum_blocks::Instance) -> io::Result<Self> {
        let takeover = takeover::on(instance.dir())?;
        continuum_base::probe!(class = "persona.kv_home.takeover", dir = %instance.dir().display(), by = ?takeover, "how a restored mind takes over the file the last stop left");
        Ok(Self { instance, takeover })
    }

    pub fn dir(&self) -> &Path {
        self.instance.dir()
    }

    /// How a file a stop left is taken over here: the one adapter for every file of a mind's (her KV, her kept points).
    pub(super) fn takeover(&self) -> &'static dyn Takeover {
        self.takeover
    }

    /// `mind`'s KV file here.
    pub(super) fn file(&self, mind: MindId) -> PathBuf {
        Self::file_in(self.dir(), mind)
    }

    /// `mind`'s KV file in a live directory `dir`: the one owner of the name.
    pub(super) fn file_in(dir: &Path, mind: MindId) -> PathBuf {
        dir.join(format!("{}.{}.kv", mind.persona.0, mind.epoch.0))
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

    /// Her memory over what the last stop left at `kept`, to run in `home`. A file that is not exactly the length `bytes`
    /// of storage maps (another layout, a torn one) is refused before it is taken. No byte is read until a page is touched.
    /// `live` is how and where this core takes the file over (`LiveFiles::preparer`).
    pub(super) fn restored(mind: MindId, kept: &Path, live: (&'static dyn Takeover, &Path), bytes: usize) -> io::Result<Self> {
        let len = Self::mapped_len(bytes).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "her storage's mapping is past what this node can address"))?;
        let found = std::fs::metadata(kept)?.len();
        if found != len as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} holds {found} bytes, her storage maps {len}", kept.display())));
        }
        let (takeover, live) = live;
        let file = takeover.open(kept, live)?;
        let region = Region::opened(TierKind::Unified, continuum_blocks::MappedRegion::open_exact(file.path(), len)?);
        Ok(Self::Mapped { block: Some(Block::new(mind, region)), file })
    }

    /// Where her mapped storage lies and its length; `None` when her storage is the fork's own.
    pub(super) fn span(&self) -> Option<(NonNull<u8>, usize)> {
        match self {
            Self::Mapped { block: Some(block), .. } => Some((block.region().as_ptr(), block.region().len())),
            Self::Mapped { block: None, .. } | Self::Native => None,
        }
    }

    /// Her restore is verified: from here she runs on her file in `home`, and it is this core's.
    pub(super) fn adopt(&mut self, mind: MindId, home: &LiveFiles) -> io::Result<()> {
        match self {
            Self::Native => Ok(()),
            Self::Mapped { file, .. } => home.takeover.keep(file, &home.file(mind)),
        }
    }

    /// Hand her file to the next start at `to`: every dirty page written and the file synced, the
    /// mapping dropped (Windows refuses to rename a file mapped here), then one durable rename. The
    /// caller has released the fork's view of it. `false` when her storage is no file of hers.
    pub(super) fn hand_over(&mut self, to: &Path) -> io::Result<bool> {
        let Self::Mapped { block, file } = self else { return Ok(false) };
        if let Some(held) = block.take() {
            if let Backing::Mapped(map) = held.region().backing() {
                map.flush()?;
            }
        }
        file.hand_over(to)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_engine::persona::{Epoch, PersonaId};

    fn home(root: &Path, name: &str, takeover: &'static dyn Takeover) -> LiveFiles {
        let (instance, _) = continuum_blocks::Instance::join(&root.join("live"), name).expect("joined");
        LiveFiles { instance, takeover }
    }

    fn write(to: NonNull<u8>, byte: u8) {
        unsafe { to.as_ptr().write(byte) } // SAFETY: the mapping's first byte, held by the caller's memory
    }

    // what this catches: an adapter that loses her file at a refusal, hands over something other than what she has now,
    // or is wrong about what a core that ends without a stop leaves. Each adapter keeps the one contract; `survives` is
    // the one thing they differ in.
    fn a_takeover_keeps_its_contract(takeover: &'static dyn Takeover, survives: bool) {
        let root = tempfile::tempdir().expect("a directory");
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        let kept = root.path().join("kept");
        let first = home(root.path(), "first", takeover);
        let (mut hers, bytes, len) = KvMemory::mapped(mind, first.file(mind), MAPPING_GRANULE).expect("mapped");
        write(bytes, 1);
        assert!(hers.hand_over(&kept).expect("handed over"));

        let dying = home(root.path(), "dying", takeover);
        let taken = |home: &LiveFiles, len: usize| KvMemory::restored(mind, &kept, (home.takeover(), &home.file(mind)), len);
        assert!(taken(&dying, len * 2).is_err(), "another length is refused");
        drop(taken(&dying, len).expect("restored, then refused by its record"));
        assert!(kept.exists() && !dying.file(mind).exists(), "a refused restore leaves her file where the manifest names it");
        let mut hers = taken(&dying, len).expect("restored");
        let (bytes, _) = hers.span().expect("mapped");
        hers.adopt(mind, &dying).expect("adopted");
        write(bytes, 2);
        std::mem::forget(hers); // the core ends without a stop: nothing of hers is dropped
        drop(dying);

        let next = home(root.path(), "next", takeover);
        assert_eq!(kept.exists(), survives);
        if survives {
            let mut hers = taken(&next, len).expect("restored again");
            let (bytes, _) = hers.span().expect("mapped");
            assert_eq!(unsafe { bytes.as_ptr().read() }, 1, "what the stop wrote, never what the dead core did"); // SAFETY: as above
            hers.adopt(mind, &next).expect("adopted");
            write(bytes, 3);
            let again = root.path().join("kept.2");
            assert!(hers.hand_over(&again).expect("handed over"));
            assert_eq!(std::fs::read(again).expect("read")[0], 3);
            assert_eq!(std::fs::read(&kept).expect("read")[0], 1, "the last generation stands until the manifest drops it");
        }
    }

    #[test]
    fn a_moved_file_is_hers_until_a_core_dies() {
        a_takeover_keeps_its_contract(&takeover::Moves, false);
    }

    #[test]
    fn a_cloned_file_outlives_a_core_that_dies() {
        let dir = tempfile::tempdir().expect("a directory");
        if continuum_host::cow_clone::clones_files(dir.path()).expect("answered") {
            a_takeover_keeps_its_contract(&takeover::Clones, true);
        }
    }
}
