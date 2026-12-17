//! Where a mind's KV storage lives (UNIFIED-PAGING.md, "One kind of block"). On every node each mind's KV
//! is a block of the block layer over her own mapped file, sparse and sized to her whole window, charged once.
//! Where the device views host memory the stream views it while she is bound and no byte is copied; where it
//! cannot (a discrete GPU) it is her rows' home on the host and a move copies rows between it and the stream.

use std::io;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use continuum_blocks::{Backing, Block, Region, TierKind};
use continuum_host::cow_clone::{clone_file, FileClone};
use continuum_persona_engine::persona::MindId;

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
    Mapped { instance: continuum_blocks::Instance },
    /// The fork's own memory, moved by copy (a context that is not the Core's shape; examples).
    Native,
}

/// Where a restore finds her KV file and where she runs.
pub(super) struct Restoring<'a> {
    /// What the last stop left, as the manifest names it.
    pub(super) kept: &'a Path,
    /// Her place in this core's own directory.
    pub(super) live: &'a Path,
}

/// A mind's KV memory, held beside her fork blocks and dropped after them.
pub(super) enum KvMemory {
    Native,
    /// Her mapped file. `owned` while it is this core's (in its instance directory: it goes with her); not while a
    /// restore verifies a file still at the path a manifest names, nor once a stop has handed it over (either way
    /// it is the next start's, and is never removed here).
    Mapped { block: Option<Block<MindId>>, path: PathBuf, owned: bool },
}

impl KvMemory {
    /// Whether she has storage of her own the stream can view.
    pub(super) fn held(&self) -> bool {
        matches!(self, Self::Mapped { .. })
    }

    /// The bytes her mapping takes for `bytes` of storage: whole pages.
    fn mapped_len(bytes: usize) -> usize {
        bytes.div_ceil(MAPPING_GRANULE) * MAPPING_GRANULE
    }

    /// A block over a new file at `path`, `bytes` rounded to whole pages, for `mind`; this core's.
    pub(super) fn mapped(mind: MindId, path: PathBuf, bytes: usize) -> io::Result<(Self, NonNull<u8>, usize)> {
        let len = Self::mapped_len(bytes);
        let region = Region::mapped(TierKind::Unified, &path, len).map_err(|refused| io::Error::other(refused.to_string()))?;
        let at = region.as_ptr();
        Ok((Self::Mapped { block: Some(Block::new(mind, region)), path, owned: true }, at, len))
    }

    /// Her memory over what the last stop left at `kept`, to run at `live`. Where the filesystem clones files she runs on
    /// a clone, and `kept` stays as the stop wrote it until the next stop's manifest replaces it, so a core that dies
    /// loses only what came after that stop (the M5, 2026-12-17 14:17Z: five minds' files, moved here by the core before
    /// and 51.7 GB in all, went with its directory, and ~892k tokens were prefilled again). Elsewhere she is mapped where
    /// she lies and moved by [`Self::adopt`]. A file that is not exactly the length `bytes` of storage maps (another
    /// layout, a torn one) is refused before either. No byte is read until a page is touched.
    pub(super) fn restored(mind: MindId, Restoring { kept, live }: Restoring<'_>, bytes: usize) -> io::Result<(Self, NonNull<u8>, usize)> {
        let len = Self::mapped_len(bytes);
        let found = std::fs::metadata(kept)?.len();
        if found != len as u64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} holds {found} bytes, her storage maps {len}", kept.display())));
        }
        let (path, owned) = match clone_file(kept, live)? {
            FileClone::Shared => (live.to_path_buf(), true),
            FileClone::Unsupported => (kept.to_path_buf(), false),
        };
        let region = match Region::mapped(TierKind::Unified, &path, len) {
            Ok(region) => region,
            Err(refused) => {
                if owned {
                    std::fs::remove_file(&path)?;
                }
                return Err(io::Error::other(refused.to_string()));
            }
        };
        let at = region.as_ptr();
        Ok((Self::Mapped { block: Some(Block::new(mind, region)), path, owned }, at, len))
    }

    /// Her restore verified: a clone is this core's already; a file mapped where the stop left it is moved to `to`, one
    /// durable rename before any byte of it can change, and from there a crash starts her cold.
    pub(super) fn adopt(&mut self, to: &Path) -> io::Result<()> {
        let Self::Mapped { path, owned: owned @ false, .. } = self else { return Ok(()) };
        continuum_host::durable::replace(path, to)?;
        *path = to.to_path_buf();
        *owned = true;
        continuum_base::probe!(class = "persona.kv_home.moved", path = %to.display(), "this filesystem clones no files: her only copy was moved, and a crash starts her cold");
        Ok(())
    }

    /// Hand her file to the next start at `to`: every dirty page written and the file synced, the
    /// mapping dropped (Windows refuses to rename a file mapped here), then one durable rename. The
    /// caller has released the fork's view of it. `false` when her storage is no file of hers.
    pub(super) fn hand_over(&mut self, to: &Path) -> io::Result<bool> {
        let Self::Mapped { block, path, owned } = self else { return Ok(false) };
        if let Some(held) = block.take() {
            if let Backing::Mapped(map) = held.region().backing() {
                map.flush()?;
            }
        }
        continuum_host::durable::fence_path(path)?;
        continuum_host::durable::replace(path, to)?;
        *path = to.to_path_buf();
        *owned = false;
        Ok(true)
    }
}

impl Drop for KvMemory {
    // A file of this core's holds only this run's KV, so it goes with her; a handed-over one is the next
    // start's and stays. The mapping is released first: Windows refuses to delete a mapped file.
    fn drop(&mut self) {
        if let Self::Mapped { block, path, owned } = self {
            drop(block.take());
            if !*owned {
                return;
            }
            if let Err(why) = std::fs::remove_file(&*path) {
                continuum_base::probe!(class = "persona.kv_home.not_removed", path = %path.display(), why = %why, "a mind's KV file was not removed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_engine::persona::{Epoch, PersonaId};

    // what this catches: a core that ends without a stop taking with it what the last stop wrote, and a stop after a
    // restore that does not hand over what she has now.
    #[test]
    fn a_core_that_dies_leaves_what_the_last_stop_wrote() {
        let dir = tempfile::tempdir().expect("a directory");
        let mind = MindId { persona: PersonaId(uuid::Uuid::now_v7()), epoch: Epoch(1) };
        let at = |name: &str| dir.path().join(name);
        let write = |to: NonNull<u8>, byte: u8| unsafe { to.as_ptr().write(byte) }; // SAFETY: the mapping's first byte, held by its memory
        let (mut first, bytes, len) = KvMemory::mapped(mind, at("first.live"), MAPPING_GRANULE).expect("mapped");
        write(bytes, 1);
        assert!(first.hand_over(&at("kept")).expect("handed over"));

        assert!(KvMemory::restored(mind, Restoring { kept: &at("kept"), live: &at("torn.live") }, len * 2).is_err(), "another length is refused");
        assert!(!at("torn.live").exists());

        let (mut dies, bytes, _) = KvMemory::restored(mind, Restoring { kept: &at("kept"), live: &at("dies.live") }, len).expect("restored");
        dies.adopt(&at("dies.live")).expect("adopted");
        write(bytes, 2);
        drop(dies);
        if !at("kept").exists() {
            assert!(!cfg!(target_os = "macos"), "APFS clones");
            return; // this filesystem clones nothing: her one copy moved
        }
        let (mut next, bytes, _) = KvMemory::restored(mind, Restoring { kept: &at("kept"), live: &at("next.live") }, len).expect("restored again");
        assert_eq!(unsafe { bytes.as_ptr().read() }, 1, "what the stop wrote, never what the dead core did"); // SAFETY: as above
        next.adopt(&at("next.live")).expect("adopted");
        write(bytes, 3);
        assert!(next.hand_over(&at("kept.2")).expect("handed over"));
        assert_eq!(std::fs::read(at("kept.2")).expect("read")[0], 3);
        assert_eq!(std::fs::read(at("kept")).expect("read")[0], 1, "the last generation stands until the manifest drops it");
    }
}
