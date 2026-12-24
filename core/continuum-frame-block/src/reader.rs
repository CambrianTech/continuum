//! The consumer's half: the block mapped where the producer wrote it, and a lease on one frame's planes.
//!
//! A lease is the only way to the bytes. It is cloned by handle, it keeps the mapping alive past the track's
//! close, and when its last holder drops, the exact frame it held is given back through the reader's `released`
//! hook. The hook only enqueues: it runs wherever the last holder drops.

use crate::header::{BlockFrame, Release, Slot};
use continuum_frame::{ArrivalTime, Generation, HostFrame, HostPlanes, PlanesError, SourceId};
use continuum_host::mapped_region::MappedRegion;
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

struct Block {
    region: MappedRegion,
    source: SourceId,
    generation: Generation,
    released: Box<dyn Fn(Release) + Send + Sync>,
}

/// One mapped block. Cheap to clone; the mapping lives while the reader or any lease does.
#[derive(Clone)]
pub struct Reader(Arc<Block>);

impl Reader {
    /// Map the announced file. `released` is called once per frame, when its last lease drops or when its
    /// header is refused; it must only enqueue.
    pub fn open(announced: Announced, released: impl Fn(Release) + Send + Sync + 'static) -> io::Result<Self> {
        let len = usize::try_from(announced.len)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a frame block longer than this address space"))?;
        Ok(Self(Arc::new(Block {
            region: MappedRegion::open(&announced.path, len)?,
            source: announced.source,
            generation: announced.generation,
            released: Box::new(released),
        })))
    }

    pub fn mapped_len(&self) -> u64 {
        self.0.region.len() as u64
    }

    /// Take the frame a header names. Its spans are checked against the mapped length here, once, before any
    /// holder reads through them.
    pub fn admit(&self, frame: BlockFrame, arrived_at: ArrivalTime) -> Result<Lease, Refused> {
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

struct Held {
    block: Arc<Block>,
    frame: HostFrame,
    slot: Slot,
}

impl Drop for Held {
    fn drop(&mut self) {
        (self.block.released)(Release { frame: self.frame.desc.id, slot: self.slot });
    }
}

/// One frame's planes, held. Clone it to share the hold; the slot is given back when the last clone drops.
#[derive(Clone)]
pub struct Lease(Arc<Held>);

impl Lease {
    pub fn frame(&self) -> &HostFrame {
        &self.0.frame
    }

    /// Plane `index` as the producer wrote it: every row `stride` bytes apart, the last row only its pixels
    /// long. `None` past the layout's planes.
    pub fn plane(&self, index: usize) -> Option<&[u8]> {
        let held = &*self.0;
        let span = held.frame.planes.spans().get(index)?;
        let size = (held.frame.desc.size.0.get(), held.frame.desc.size.1.get());
        let shape = held.frame.desc.pixels.plane_shape(index, size)?;
        // HostPlanes::new proved this range is inside the mapped length, a usize, so neither step can wrap
        let len = u64::from(span.rows.saturating_sub(1)) * u64::from(span.stride) + shape.row_bytes;
        let start = span.offset as usize;
        held.block.region.as_slice().get(start..start + len as usize)
    }
}
