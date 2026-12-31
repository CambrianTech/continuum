//! A preserved mind's restore in three parts, so only the part that needs the engine's context runs on its thread
//! (UNIFIED-PAGING.md, "Restore is on demand for every stream"):
//!
//! 1. [`UnifiedTier::quote`], the driver's: what her record says her storage takes on this context.
//! 2. [`Preparer::prepare`], a worker's: the file the last stop left is taken over as this core's filesystem allows and
//!    mapped. No byte of hers is read and nothing of the engine's is touched, so it runs beside any step.
//! 3. [`UnifiedTier::attach`], the driver's again, and the one publisher: her storage attached, her record read over
//!    it, and only then the file kept as this core's. A refusal at any part leaves the file where the manifest names it.
//!
//! A restore that must grow her storage holds two mappings, the source it reads and the destination it fills; the
//! source stays as the stop left it until the attach has published the destination (`Prepared::source`).

use std::io;
use std::path::{Path, PathBuf};

use continuum_blocks::Region;
use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::TierRefusal;
use llama::PersonaBlocks;

use super::kv_home::{KvMemory, LiveFiles, Takeover};
use super::{native, owner_of, refused, visual, Blocks, KvHome, Saved, UnifiedTier};

/// What her record says her storage takes on this context, for the stop of `generation`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quote {
    pub mind: MindId,
    pub generation: u64,
    /// The bytes her storage maps: a file of any other length is refused before it is taken.
    pub bytes: usize,
}

/// Where this core takes preserved files over, apart from the engine's context: a worker holds one.
#[derive(Debug, Clone)]
pub struct Preparer {
    dir: PathBuf,
    takeover: &'static dyn Takeover,
}

/// A mind's memory mapped and not yet hers: nothing views it until [`UnifiedTier::attach`] publishes it.
pub struct Prepared {
    quote: Quote,
    memory: KvMemory,
    /// What the stop left, mapped as it was, when her storage is filled from it rather than taken over in place.
    /// Dropped only after the attach has published the destination.
    source: Option<Region>,
}

impl Prepared {
    /// What this was prepared against: the attach refuses any other.
    pub fn quote(&self) -> Quote {
        self.quote
    }

    /// The stop's own bytes, when the restore reads them into a fresh destination.
    pub fn source(&self) -> Option<&Region> {
        self.source.as_ref()
    }

    /// The same memory, filled from `source`, which stays mapped as the stop left it until the attach publishes.
    pub fn filled_from(self, source: Region) -> Self {
        Self { source: Some(source), ..self }
    }
}

impl LiveFiles {
    /// The part of this home a worker prepares restores with.
    pub fn preparer(&self) -> Preparer {
        Preparer { dir: self.dir().to_path_buf(), takeover: self.takeover() }
    }
}

impl Preparer {
    /// Her memory over what the last stop left at `kv`, as `quote` sizes it. Runs anywhere: it reads only the file's
    /// length, and a page of hers is read when it is first touched.
    pub fn prepare(&self, quote: Quote, kv: &Path) -> io::Result<Prepared> {
        let live = LiveFiles::file_in(&self.dir, quote.mind);
        let memory = KvMemory::restored(quote.mind, kv, (self.takeover, &live), quote.bytes)?;
        Ok(Prepared { quote, memory, source: None })
    }
}

impl UnifiedTier<'_, '_> {
    /// The preparer of this tier's home, where minds' storage is their mapped files.
    pub fn preparer(&self) -> Option<Preparer> {
        match &self.home {
            KvHome::Mapped(files) => Some(files.preparer()),
            KvHome::Native => None,
        }
    }

    /// What `record` says `mind`'s storage takes here. The fork checks her owner, epoch, generation and layout.
    pub fn quote(&mut self, mind: MindId, record: &Path, generation: u64) -> Result<Quote, TierRefusal> {
        let mut blocks = PersonaBlocks::new(self.ctx, owner_of(mind)).ok_or_else(|| refused(mind, "this context's memory has no persona move"))?;
        let bytes = blocks.file_storage(self.ctx, record, generation).map_err(|e| native(mind, "the fork refused her storage layout", e))?;
        Ok(Quote { mind, generation, bytes })
    }

    /// Publish `prepared` as her blocks: her storage attached, her record read over it, her file kept as this core's.
    /// Refused when her record no longer quotes what it was prepared against (another stop's record at that name).
    pub fn attach(&mut self, prepared: Prepared, record: &Path) -> Result<Blocks, TierRefusal> {
        let Prepared { quote, mut memory, source } = prepared;
        let mind = quote.mind;
        if self.quote(mind, record, quote.generation)? != quote {
            return Err(refused(mind, "her record quotes other storage than her memory was prepared for"));
        }
        let KvHome::Mapped(files) = &self.home else { return Err(refused(mind, "her KV file needs a mapped home on this node")) };
        let (at, len) = memory.span().ok_or_else(|| refused(mind, "her prepared memory is no mapped file"))?;
        let mut blocks = PersonaBlocks::new(self.ctx, owner_of(mind)).ok_or_else(|| refused(mind, "this context's memory has no persona move"))?;
        // SAFETY: `memory` owns the mapping and is held in her `Blocks` after the fork's blocks, so it outlives the
        // tensors that view it; nothing but the fork writes it.
        unsafe { blocks.attach_storage(self.ctx, at, len) }.map_err(|refusal| native(mind, "the fork refused her KV file as her storage", refusal))?;
        blocks.read_file(record, quote.generation).map_err(|e| native(mind, "the fork refused her record", e))?;
        memory.adopt(mind, files).map_err(|_| refused(mind, "her KV file could not be moved into this core's directory"))?;
        drop(source); // the destination is published: what the stop left is no longer read
        let kept = self.kept_for(mind);
        Ok(Blocks { native: blocks, saved: Saved::Restored, sight: visual::Boundary::default(), memory, _resident: self.graphs.resident(), paging: continuum_blocks::Paging::default(), reached: 0, kept })
    }
}
