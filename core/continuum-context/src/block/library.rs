//! One block per content on a node (UNIFIED-PAGING.md, "Shared across minds, and compressed by sharing"; Joel,
//! 2026-12-02: "It'll be shared across persona or the predictions could. Gives you compression ideas"). A file, a tool
//! schema, a result read by several minds is the same bytes: the library hands every producer the block already alive
//! for them, so it is encoded, embedded and predicted once for all of them, and a file's new revision shares every
//! unchanged span with the old one. It holds blocks weakly: a block lives by its holders, never by the library.

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use parking_lot::Mutex;

use super::{Birth, MemoryBlock, PlaceRefused};
use crate::cause::ContentHash;

#[derive(Default)]
struct Shelf {
    by_content: HashMap<ContentHash, Weak<MemoryBlock>>,
    /// Live entries at the last sweep: the shelf sweeps its dead entries when it has grown to twice that.
    live_at_sweep: usize,
}

#[derive(Default)]
pub struct Library {
    shelf: Mutex<Shelf>,
}

/// Whether the library handed back a block already alive, or a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Shared,
    New,
}

impl Library {
    /// The block holding `bytes`: the one alive for that content if any (adopted under `birth.under` too, so the
    /// new parent holds the same block), else one born from `birth`.
    pub fn bytes(&self, birth: Birth, bytes: &[u8]) -> Result<(Arc<MemoryBlock>, Found), PlaceRefused> {
        self.shelved(ContentHash::of_bytes(bytes), birth, |birth| MemoryBlock::from_bytes(birth, bytes))
    }

    /// The block holding token `ids` born under the tokenizer's current revision (her generated span): the one alive
    /// for those ids under that revision if any, else one born from `birth`. Ids under another revision are another
    /// content, never shared with these.
    pub fn tokens(&self, birth: Birth, ids: &[i32]) -> Result<(Arc<MemoryBlock>, Found), PlaceRefused> {
        let revision = birth.encoders.encode.revision();
        self.shelved(ContentHash::of_tokens(revision.0, ids), birth, |birth| MemoryBlock::from_tokens(birth, ids))
    }

    /// The block alive for `content` (adopted under `birth.under` too), else the one `born` makes, shelved weakly.
    fn shelved(
        &self,
        content: ContentHash,
        birth: Birth,
        born: impl FnOnce(Birth) -> Result<Arc<MemoryBlock>, PlaceRefused>,
    ) -> Result<(Arc<MemoryBlock>, Found), PlaceRefused> {
        let mut shelf = self.shelf.lock();
        if let Some(alive) = shelf.by_content.get(&content).and_then(Weak::upgrade) {
            if let Some(parent) = birth.under {
                parent.adopt(Arc::clone(&alive));
            }
            return Ok((alive, Found::Shared));
        }
        let block = born(birth)?;
        shelf.by_content.insert(content, Arc::downgrade(&block));
        if shelf.by_content.len() >= 2 * shelf.live_at_sweep.max(1) {
            shelf.by_content.retain(|_, held| held.strong_count() > 0);
            shelf.live_at_sweep = shelf.by_content.len();
        }
        Ok((block, Found::New))
    }
}
