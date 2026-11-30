//! Her gene's optimizer block (MIND-PARTS.md §8c point 3): her shadow's optimizer state (gradient accumulators, AdamW
//! moments) in a file-backed region of the one block layer, mapped for the optimizer's life, so native code's
//! pointers into it never move. Demoting it writes it back and gives up its resident pages; the next step's read
//! faults them in. Its first page is a header: what it is, the layout it was written for, and the steps committed.

use std::path::{Path, PathBuf};
use std::ptr::NonNull;

use continuum_blocks::{Region, TierKind};
use llama::{OptimizerBlock, OptimizerStorage};

/// One page on every host this runs on; a multiple of every buffer type's alignment.
const HEADER: usize = 16_384;
/// "contopt1": a block this layout wrote.
const MAGIC: u64 = u64::from_le_bytes(*b"contopt1");

/// Her gene's optimizer block, mapped on first ask and held until the shadow is dropped.
pub struct GeneBlock {
    path: PathBuf,
    region: Option<Region>,
}

impl GeneBlock {
    /// The block in the file at `path`: restored when the file holds one written for the same layout, fresh when it
    /// holds nothing yet.
    pub fn at(path: &Path) -> Self {
        Self { path: path.to_path_buf(), region: None }
    }

    /// Where it lives: a generation's optimizer state is this file (flushed, then cloned).
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The header's three words, in place at the start of the block.
struct Header {
    magic: *mut u64,
    layout: *mut u64,
    steps: NonNull<i64>,
}

impl Header {
    fn over(base: NonNull<u8>) -> Self {
        let words = base.as_ptr().cast::<u64>();
        // SAFETY: the region is at least HEADER bytes and page-aligned, so its first three words are aligned and ours
        Self { magic: words, layout: unsafe { words.add(1) }, steps: unsafe { NonNull::new_unchecked(words.add(2).cast::<i64>()) } }
    }
}

impl OptimizerStorage for GeneBlock {
    fn give(&mut self, bytes: usize, alignment: usize) -> Option<OptimizerBlock> {
        if self.region.is_some() || alignment == 0 || HEADER % alignment != 0 {
            return None; // asked once per optimizer; a second ask would move the memory under the first
        }
        let region = match Region::mapped(TierKind::Unified, &self.path, HEADER + bytes) {
            Ok(region) => region,
            Err(refused) => {
                continuum_base::probe!(class = "learning.gene_block_refused", path = %self.path.display(), refused = %refused,
                    "her gene's optimizer block could not be mapped");
                return None;
            }
        };
        let base = region.as_ptr();
        let header = Header::over(base);
        // SAFETY: the header's words are inside the mapped region (above), which nothing else reads or writes yet
        let (magic, layout) = unsafe { (*header.magic, *header.layout) };
        let restored = match (magic, layout) {
            (MAGIC, written) if written == bytes as u64 => true,
            (MAGIC, written) => {
                continuum_base::probe!(class = "learning.gene_block_other_layout", path = %self.path.display(), written, asked = bytes as u64,
                    "her gene's optimizer block was written for another layout: refused, never reset");
                return None;
            }
            _ => {
                // SAFETY: as above
                unsafe {
                    *header.magic = MAGIC;
                    *header.layout = bytes as u64;
                }
                false
            }
        };
        // SAFETY: HEADER < the region's length (HEADER + bytes, bytes > 0 as native code asks)
        let data = unsafe { NonNull::new_unchecked(base.as_ptr().add(HEADER)) };
        self.region = Some(region);
        Some(OptimizerBlock { data, len: bytes, steps: header.steps, restored })
    }
}
