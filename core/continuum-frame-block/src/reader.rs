//! The consumer's half: the block mapped where the producer wrote it, and a lease on one frame's planes.
//!
//! A lease is the only way to the bytes. It is cloned by handle, it keeps the mapping alive past the track's
//! close, and when its last holder drops, the exact frame it held is given back through the reader's `released`
//! hook. The hook only enqueues: it runs wherever the last holder drops.

use crate::header::{BlockFrame, Release, Slot};
use continuum_frame::{ArrivalTime, Generation, HostFrame, HostPlanes, PlanesError, SourceId};
use continuum_host::mapped_region::{MappedRegion, Mapping};
use std::io;
use std::path::PathBuf;
use std::sync::Arc;

/// The block a producer announced.
#[derive(Clone, Debug)]
pub struct Announced {
    pub path: PathBuf,
    pub len: u64,
    pub source: SourceId,
    pub generation: Generation,
}

/// Why a header did not become a lease. Its slot is given back all the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the frame is of binding {given:?}, this block is binding {block:?}")]
    Binding { given: (SourceId, Generation), block: (SourceId, Generation) },
    #[error("the frame's planes are not inside the block: {0}")]
    Planes(PlanesError),
}

struct Block<M> {
    region: M,
    source: SourceId,
    generation: Generation,
    released: Box<dyn Fn(Release) + Send + Sync>,
}

/// One mapped block, held as `M`: the mapped file itself, or an owner that wraps it (the block layer's region,
/// which a device reads in place). Cheap to clone; the mapping lives while the reader or any lease does.
pub struct Reader<M = MappedRegion>(Arc<Block<M>>);

impl<M> Clone for Reader<M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl Reader {
    /// Map the announced file. `released` is as in [`Reader::over`].
    pub fn open(announced: Announced, released: impl Fn(Release) + Send + Sync + 'static) -> io::Result<Self> {
        Ok(Self::over(announced.map()?, announced.source, announced.generation, released))
    }
}

impl Announced {
    /// The announced file, mapped: nothing created or extended.
    pub fn map(&self) -> io::Result<MappedRegion> {
        let len = usize::try_from(self.len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a frame block longer than this address space"))?;
        MappedRegion::open(&self.path, len)
    }
}

impl<M: Mapping> Reader<M> {
    /// Read binding (`source`, `generation`) from `mapping`. `released` is called once per frame, when its last
    /// lease drops or when its header is refused; it must only enqueue.
    pub fn over(
        mapping: M,
        source: SourceId,
        generation: Generation,
        released: impl Fn(Release) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Block { region: mapping, source, generation, released: Box::new(released) }))
    }

    pub fn mapped_len(&self) -> u64 {
        self.0.region.mapped_len() as u64
    }

    /// Take the frame a header names. Its spans are checked against the mapped length here, once, before any
    /// holder reads through them.
    pub fn admit(&self, frame: BlockFrame, arrived_at: ArrivalTime) -> Result<Lease<M>, Refused> {
        let block = (self.0.source, self.0.generation);
        let given = (frame.desc.id.source, frame.desc.id.generation);
        let checked = if given == block {
            HostPlanes::new(&frame.desc, frame.spans(), self.mapped_len()).map_err(Refused::Planes)
        } else {
            Err(Refused::Binding { given, block })
        };
        match checked {
            Ok(planes) => Ok(Lease(Arc::new(Held {
                block: self.0.clone(),
                frame: HostFrame { desc: frame.desc, arrived_at, planes },
                slot: frame.slot,
            }))),
            Err(refused) => {
                (self.0.released)(Release { frame: frame.desc.id, slot: frame.slot });
                Err(refused)
            }
        }
    }
}

struct Held<M> {
    block: Arc<Block<M>>,
    frame: HostFrame,
    slot: Slot,
}

impl<M> Drop for Held<M> {
    fn drop(&mut self) {
        (self.block.released)(Release { frame: self.frame.desc.id, slot: self.slot });
    }
}

/// One frame's planes, held. Clone it to share the hold; the slot is given back when the last clone drops.
pub struct Lease<M = MappedRegion>(Arc<Held<M>>);

impl<M> Clone for Lease<M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<M: Mapping> Lease<M> {
    pub fn frame(&self) -> &HostFrame {
        &self.0.frame
    }

    /// The whole block the frame lies in, as its holder: a device wraps it once per binding and reads each
    /// plane at its span's offset, with no copy.
    pub fn block(&self) -> &M {
        &self.0.block.region
    }

    /// Plane `index` as the producer wrote it: every row `stride` bytes apart, the last row only its pixels
    /// long. `None` past the layout's planes.
    pub fn plane(&self, index: usize) -> Option<&[u8]> {
        let held = &*self.0;
        let span = held.frame.planes.spans().get(index)?;
        let size = (held.frame.desc.size.0.get(), held.frame.desc.size.1.get());
        let shape = held.frame.desc.pixels.plane_shape(index, size)?;
        let len = u64::from(span.rows.saturating_sub(1)) * u64::from(span.stride) + shape.row_bytes;
        let start = usize::try_from(span.offset).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?).filter(|end| *end <= held.block.region.mapped_len())?;
        // SAFETY: start..end is inside the mapping (checked on the line above), which lives while this lease
        // holds its block. The range lies in this frame's slot, and the producer writes a slot only after the
        // release this lease emits when it drops, so no one writes these bytes while the slice is borrowed
        // from the lease. No reference is ever formed over the rest of the block, which the producer may be
        // writing.
        Some(unsafe { std::slice::from_raw_parts(held.block.region.base().as_ptr().add(start), end - start) })
    }
}
