//! Her gene's optimizer block (MIND-PARTS.md §8c point 3): her shadow's optimizer state (gradient accumulators, AdamW
//! moments) in a file-backed region of the one block layer, mapped for the optimizer's life, so native code's
//! pointers into it never move. Demoting it writes it back and gives up its resident pages; the next step's read
//! faults them in. Its first page is a header: what it is, the layout it was written for, its size, and the steps
//! committed.
//!
//! A block is fresh or restored by intent, never by what a file happens to hold (Codex on 577e6909fa): a fresh one
//! replaces any file at its path; a restored one is checked whole (its exact length, its header, its layout
//! fingerprint) by reading it before anything maps or resizes it, and any mismatch is refused with the file unchanged.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use continuum_blocks::{Holder, Region, TierKind};
use llama::{Demoted, OptimizerBlock, OptimizerStorage};

/// One page on every host this runs on; a multiple of every buffer type's alignment.
const HEADER: usize = 16_384;
/// "contopt2": a block of this header (magic, layout fingerprint, size, steps).
const MAGIC: u64 = u64::from_le_bytes(*b"contopt2");
/// The header's words: magic, layout, size, steps.
const WORDS: usize = 4;

/// Whether the block starts from nothing or from state saved before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Intent {
    Fresh,
    Restore,
}

/// Why a block was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeneBlockRefusal {
    /// Asked a second time: a second give would move the memory under the first optimizer.
    AskedTwice,
    /// The buffer type's alignment does not divide the header.
    Alignment(usize),
    /// A restore whose file is missing or unreadable.
    Unreadable(String),
    /// A restore whose file is not exactly the header and the bytes asked (a truncated or grown copy).
    Length { found: u64, expected: u64 },
    /// A restore whose header is not this format's.
    NotABlock,
    /// A restore written for another layout or size.
    OtherLayout { written: u64, asked: u64 },
    /// The block layer refused the mapping.
    Mapping(String),
}

/// Her gene's optimizer block, mapped on first ask and held until the shadow is dropped.
pub struct GeneBlock {
    path: PathBuf,
    intent: Intent,
    region: Option<Region>,
    /// Whose memory it is, and where that is claimed: her file is charged to her (`kv_home::holder`).
    holder: Holder,
}

impl GeneBlock {
    /// A new block at `path` for `holder`, claimed once mapped: any file there is replaced.
    pub fn fresh(path: &Path, holder: Holder) -> Self {
        Self { path: path.to_path_buf(), intent: Intent::Fresh, region: None, holder }
    }

    /// The block saved at `path` for `holder`, claimed once mapped, given only if it is whole and written for the layout
    /// asked.
    pub fn restore(path: &Path, holder: Holder) -> Self {
        Self { path: path.to_path_buf(), intent: Intent::Restore, region: None, holder }
    }

    /// Where it lives: a generation's optimizer state is this file (flushed, then cloned).
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn map(&mut self, bytes: usize, layout: u64, alignment: usize) -> Result<OptimizerBlock, GeneBlockRefusal> {
        if self.region.is_some() {
            return Err(GeneBlockRefusal::AskedTwice);
        }
        if alignment == 0 || HEADER % alignment != 0 {
            return Err(GeneBlockRefusal::Alignment(alignment));
        }
        let total = HEADER + bytes;
        match self.intent {
            Intent::Restore => check_saved(&self.path, &Asked { total: total as u64, layout, bytes: bytes as u64 })?,
            Intent::Fresh => match std::fs::remove_file(&self.path) {
                Ok(()) => {}
                Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => {}
                Err(failed) => return Err(GeneBlockRefusal::Unreadable(failed.to_string())),
            },
        }
        let region = Region::mapped(TierKind::Unified, &self.path, total, &self.holder).map_err(|refused| GeneBlockRefusal::Mapping(refused.to_string()))?;
        let base = region.as_ptr();
        let words = base.as_ptr().cast::<u64>();
        // SAFETY: the region is HEADER + bytes long and page-aligned, so its first WORDS words are aligned and inside it;
        // nothing else reads or writes it yet
        let steps = unsafe {
            if self.intent == Intent::Fresh {
                words.write(MAGIC);
                words.add(1).write(layout);
                words.add(2).write(bytes as u64);
                words.add(3).cast::<i64>().write(0);
            }
            NonNull::new_unchecked(words.add(3).cast::<i64>())
        };
        // SAFETY: HEADER < the region's length (HEADER + bytes, bytes > 0 as native code asks)
        let data = unsafe { NonNull::new_unchecked(base.as_ptr().add(HEADER)) };
        self.region = Some(region);
        Ok(OptimizerBlock { data, len: bytes, steps, restored: self.intent == Intent::Restore })
    }
}

/// What a restore asks of a saved block: its whole file length, the layout, and the payload bytes.
#[derive(Clone, Copy)]
struct Asked {
    total: u64,
    layout: u64,
    bytes: u64,
}

/// A saved block, read before it is mapped: exactly `asked.total` bytes long, this format's header, `asked.layout` and `asked.bytes`.
fn check_saved(path: &Path, asked: &Asked) -> Result<(), GeneBlockRefusal> {
    let Asked { total, layout, bytes } = *asked;
    let mut file = std::fs::File::open(path).map_err(|failed| GeneBlockRefusal::Unreadable(failed.to_string()))?;
    let found = file.metadata().map_err(|failed| GeneBlockRefusal::Unreadable(failed.to_string()))?.len();
    if found != total {
        return Err(GeneBlockRefusal::Length { found, expected: total });
    }
    let mut header = [0u8; WORDS * 8];
    file.read_exact(&mut header).map_err(|failed| GeneBlockRefusal::Unreadable(failed.to_string()))?;
    let word = |at: usize| {
        let mut le = [0u8; 8];
        le.copy_from_slice(&header[at * 8..at * 8 + 8]);
        u64::from_le_bytes(le)
    };
    if word(0) != MAGIC {
        return Err(GeneBlockRefusal::NotABlock);
    }
    if word(1) != layout || word(2) != bytes {
        return Err(GeneBlockRefusal::OtherLayout { written: word(1), asked: layout });
    }
    Ok(())
}

impl OptimizerStorage for GeneBlock {
    fn give(&mut self, bytes: usize, layout: u64, alignment: usize) -> Option<OptimizerBlock> {
        match self.map(bytes, layout, alignment) {
            Ok(block) => Some(block),
            Err(refused) => {
                continuum_base::probe!(class = "learning.gene_block_refused", path = %self.path.display(), refused = ?refused,
                    "her gene's optimizer block was not given");
                None
            }
        }
    }

    /// The block's dirty pages to its file (the block layer's msync), so a clone of the file holds every committed
    /// step. A block never asked for has nothing written to flush.
    fn flush(&mut self) -> std::io::Result<()> {
        match &self.region {
            None => Ok(()),
            Some(region) => match region.backing() {
                continuum_blocks::Backing::Mapped(map) => map.flush(),
                continuum_blocks::Backing::Host { .. } => Err(std::io::Error::other("her optimizer block is host memory with no file to flush to")),
            },
        }
    }

    /// The block's dirty pages to its file, then its resident pages given up (the block layer's msync and release);
    /// the resident bytes after are the OS's count. A block never asked for was not given: native code holds the state.
    fn demote(&mut self) -> std::io::Result<Demoted> {
        match &self.region {
            None => Ok(Demoted::NotGiven),
            Some(region) => match region.backing() {
                continuum_blocks::Backing::Mapped(map) => {
                    map.demote()?;
                    let resident = u64::try_from(map.resident()?).map_err(std::io::Error::other)?;
                    Ok(Demoted::Paged { resident })
                }
                continuum_blocks::Backing::Host { .. } => Err(std::io::Error::other("her optimizer block is host memory with no file to page to")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("gene-block-{}-{name}.opt", std::process::id()))
    }

    fn steps_of(block: &OptimizerBlock) -> i64 {
        // SAFETY: the slot is inside the block's mapped header while the GeneBlock holding it lives
        unsafe { *block.steps.as_ptr() }
    }

    // what this catches: a yield that loses her optimizer's moments, or one that pages nothing out. A written block
    // demotes to its file (the OS counts fewer resident bytes, never more than before) and reads back byte for byte.
    #[test]
    fn a_demoted_block_gives_up_its_pages_and_reads_back_whole() {
        let (bytes, layout) = (1usize << 20, 0xd0d0_u64);
        let path = scratch("demote");
        let mut block = GeneBlock::fresh(&path, continuum_blocks::fixtures::holder());
        let given = block.map(bytes, layout, 64).expect("test: a fresh block maps");
        // SAFETY: `given` is the block's own mapped payload, `bytes` long, while `block` lives
        let payload = unsafe { std::slice::from_raw_parts_mut(given.data.as_ptr(), bytes) };
        for (at, byte) in payload.iter_mut().enumerate() {
            *byte = (at % 251) as u8;
        }
        let before = match &block.region {
            Some(region) => match region.backing() {
                continuum_blocks::Backing::Mapped(map) => map.resident().expect("test: residency measured"),
                continuum_blocks::Backing::Host { .. } => panic!("test: a gene block is mapped"),
            },
            None => panic!("test: mapped"),
        };
        let Demoted::Paged { resident } = block.demote().expect("test: it demotes") else { panic!("test: a mapped block pages") };
        assert!(resident < before as u64, "paged out: {resident} resident of {before} before");
        assert!(payload.iter().enumerate().all(|(at, byte)| *byte == (at % 251) as u8), "every byte reads back from its file");
        drop(block);
        let _ = std::fs::remove_file(&path); // test scratch
    }

    // what this catches (Codex on 577e6909fa): a truncated saved block zero-extended and admitted as restored, a file
    // of another layout of equal size admitted, or a restore that changes the file it refuses
    #[test]
    fn a_restore_is_admitted_whole_or_refused_with_the_file_unchanged() {
        let (bytes, layout) = (4096usize, 0xfeed_u64);
        let path = scratch("restore");
        {
            let mut fresh = GeneBlock::fresh(&path, continuum_blocks::fixtures::holder());
            let block = fresh.map(bytes, layout, 64).expect("test: a fresh block maps");
            assert!(!block.restored);
            // SAFETY: the slot is the block's own, mapped while `fresh` lives
            unsafe { block.steps.as_ptr().write(5) };
        }
        {
            let mut restored = GeneBlock::restore(&path, continuum_blocks::fixtures::holder());
            let block = restored.map(bytes, layout, 64).expect("test: a whole block restores");
            assert!(block.restored);
            assert_eq!(steps_of(&block), 5, "the committed steps travel with the block");
        }
        assert!(matches!(GeneBlock::restore(&path, continuum_blocks::fixtures::holder()).map(bytes, 0xbeef, 64), Err(GeneBlockRefusal::OtherLayout { .. })), "another layout of equal size");

        let whole = std::fs::read(&path).expect("test: the saved block reads");
        let truncated = &whole[..whole.len() - 1];
        std::fs::write(&path, truncated).expect("test: the truncated copy writes");
        assert!(matches!(GeneBlock::restore(&path, continuum_blocks::fixtures::holder()).map(bytes, layout, 64), Err(GeneBlockRefusal::Length { .. })));
        assert_eq!(std::fs::read(&path).expect("test: it reads back"), truncated, "a refused restore leaves the file as it was");

        let mut fresh = GeneBlock::fresh(&path, continuum_blocks::fixtures::holder());
        let block = fresh.map(bytes, layout, 64).expect("test: a fresh block replaces what was there");
        assert!(!block.restored);
        assert_eq!(steps_of(&block), 0);
        assert!(matches!(fresh.map(bytes, layout, 64), Err(GeneBlockRefusal::AskedTwice)));
        drop(fresh);
        assert!(std::fs::remove_file(&path).is_ok());
    }
}
