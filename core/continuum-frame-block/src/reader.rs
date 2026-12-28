//! The consumer's half: the block mapped where the producer wrote it, and a lease on one frame's planes.
//!
//! A lease is the only way to the bytes. It is cloned by handle, it keeps the mapping alive past the track's
//! close, and when its last holder drops, the exact frame it held is given back through the reader's `released`
//! hook. The hook only enqueues: it runs wherever the last holder drops.

use crate::header::{BlockFrame, Release, Slot};
use crate::opening::Opening;
use continuum_frame::{ArrivalTime, FrameId, Generation, HostFrame, HostPlanes, PlanesError, SourceId};
use continuum_host::mapped_region::{MappedRegion, Mapping};
use std::io;
use std::path::PathBuf;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

/// The block a producer announced.
#[derive(Clone, Debug)]
pub struct Announced {
    pub path: PathBuf,
    pub len: u64,
    /// How long each of its slots is: slot `n` is the bytes from `n * slot_len`, and a frame's planes lie in the one it names.
    pub slot_len: u64,
    /// How many slots it has.
    pub slots: u8,
    pub source: SourceId,
    pub generation: Generation,
}

/// Why a header did not become a lease. A frame refused for its binding or its planes is given back all the
/// same, unless this reader holds it or has given it back already: one frame is given back once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("the frame is of binding {given:?}, this block is binding {block:?}")]
    Binding { given: (SourceId, Generation), block: (SourceId, Generation) },
    #[error("the frame's planes do not end inside the slot it names: {0}")]
    Planes(PlanesError),
    /// The block has no such slot, or a plane starts before it: what holds that slot unwritten does not hold them.
    #[error("the frame's planes are not in slot {0:?}, which it names")]
    OutsideSlot(Slot),
    /// The header of a frame already given back: its slot may hold another frame by now. Nothing is released.
    #[error("frame {0:?} was already given back")]
    Repeated(FrameId),
    /// The slot still holds another frame this reader has not given back. Nothing is released.
    #[error("slot {slot:?} still holds {holds:?}")]
    SlotHeld { slot: Slot, holds: FrameId },
}

/// What a slot last held here: one frame is admitted once, however often its header arrives.
enum Seat<M> {
    Live { id: FrameId, held: Weak<Held<M>> },
    Released(FrameId),
}

struct Block<M> {
    region: continuum_pass::Addressed<M>,
    slot_len: u64,
    slots: u8,
    source: SourceId,
    generation: Generation,
    opening: Opening,
    released: Box<dyn Fn(Release) + Send + Sync>,
    seats: Mutex<HashMap<u8, Seat<M>>>,
}

impl<M> Block<M> {
    fn seats(&self) -> MutexGuard<'_, HashMap<u8, Seat<M>>> {
        self.seats.lock().unwrap_or_else(PoisonError::into_inner) // unwrap_or_else: every write to the table is one insert, so a poisoned table is still a whole one
    }
}

/// One mapped block, held as `M`: the mapped file itself, or an owner that wraps it (the block layer's region,
/// which a device reads in place). Cheap to clone; the mapping lives while the reader or any lease does.
pub struct Reader<M = MappedRegion>(Arc<Block<M>>);

impl<M> Clone for Reader<M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<M> Reader<M> {
    /// Which opening of a block this reader is: what its close names.
    pub fn opening(&self) -> Opening {
        self.0.opening
    }
}

impl Reader {
    /// Map the announced file. `released` is as in [`Reader::over`].
    pub fn open(announced: Announced, released: impl Fn(Release) + Send + Sync + 'static) -> io::Result<Self> {
        Ok(Self::over(announced.map()?, &announced, released))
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
    /// Read the binding `announced` names from `mapping`, which is its file mapped. `released` is called once per frame,
    /// when its last lease drops or when its header is refused; it must only enqueue.
    pub fn over(
        mapping: M,
        announced: &Announced,
        released: impl Fn(Release) + Send + Sync + 'static,
    ) -> Self {
        Self(Arc::new(Block {
            region: continuum_pass::Addressed::new(mapping),
            slot_len: announced.slot_len,
            slots: announced.slots,
            source: announced.source,
            generation: announced.generation,
            opening: Opening::next(),
            released: Box::new(released),
            seats: Mutex::default(),
        }))
    }

    pub fn mapped_len(&self) -> u64 {
        self.0.region.mapped_len() as u64
    }

    /// The frame's planes, when every one lies in the slot it names: a lease keeps that slot unwritten, and nothing else.
    /// The slot is one the block has, so the padding past the last (the mapping is whole pages) is nobody's.
    fn planes_of(&self, frame: &BlockFrame) -> Result<HostPlanes, Refused> {
        let outside = Refused::OutsideSlot(frame.slot);
        if frame.slot.0 >= self.0.slots {
            return Err(outside);
        }
        let start = self.0.slot_len.checked_mul(u64::from(frame.slot.0)).ok_or(outside)?;
        let end = start.checked_add(self.0.slot_len).filter(|end| *end <= self.mapped_len()).ok_or(outside)?;
        if frame.spans().iter().any(|span| span.offset < start) {
            return Err(outside);
        }
        HostPlanes::new(&frame.desc, frame.spans(), end).map_err(Refused::Planes)
    }

    /// Take the frame a header names. Its spans are checked against the slot it names here, once, before any
    /// holder reads through them.
    pub fn admit(&self, frame: BlockFrame, arrived_at: ArrivalTime) -> Result<Lease<M>, Refused> {
        let block = (self.0.source, self.0.generation);
        let given = (frame.desc.id.source, frame.desc.id.generation);
        let checked = if given == block {
            self.planes_of(&frame)
        } else {
            Err(Refused::Binding { given, block })
        };
        // One admission per frame: a repeated header shares the first lease, so no release of one frees a slot
        // another still reads; a header that arrives after its frame was given back is refused and frees nothing.
        let id = frame.desc.id;
        let mut seats = self.0.seats();
        let planes = match checked {
            Ok(planes) => planes,
            Err(refused) => {
                // The seat is read before anything is given back. A frame seated here is given back by its
                // lease, once: a header for it that cannot be read frees nothing under that lease.
                let seat = seats.get(&frame.slot.0);
                let seated_here = matches!(seat, Some(Seat::Live { id: seated, .. } | Seat::Released(seated)) if *seated == id);
                // A frame of this block given back here is seated as given back, so a later header for it is
                // refused as repeated. Another frame's live seat stays: its lease still reads the slot.
                let seat_is_free = !matches!(seat, Some(Seat::Live { .. }));
                if !seated_here && given == block && seat_is_free {
                    seats.insert(frame.slot.0, Seat::Released(id));
                }
                drop(seats);
                if !seated_here {
                    (self.0.released)(Release { frame: id, slot: frame.slot });
                }
                return Err(refused);
            }
        };
        let seated = match seats.get(&frame.slot.0) {
            Some(Seat::Live { id: seated, held }) => Some((*seated, held.upgrade(), true)),
            Some(Seat::Released(given_back)) => Some((*given_back, None, false)),
            None => None,
        };
        match seated {
            Some((seated, Some(held), _)) => {
                // the table is let go first: if this handle is the last, its drop takes the table
                drop(seats);
                return if seated == id { Ok(Lease(held)) } else { Err(Refused::SlotHeld { slot: frame.slot, holds: seated }) };
            }
            // given back, or its last holder is dropping now and its release is on the way
            Some((seated, None, _)) if seated == id => return Err(Refused::Repeated(id)),
            Some((seated, None, true)) => return Err(Refused::SlotHeld { slot: frame.slot, holds: seated }),
            Some((_, None, false)) | None => {}
        }
        let held = Arc::new(Held {
            admission: Admission::next(),
            block: self.0.clone(),
            frame: HostFrame { desc: frame.desc, arrived_at, planes },
            slot: frame.slot,
        });
        seats.insert(frame.slot.0, Seat::Live { id, held: Arc::downgrade(&held) });
        Ok(Lease(held))
    }
}

struct Held<M> {
    admission: Admission,
    block: Arc<Block<M>>,
    frame: HostFrame,
    slot: Slot,
}

impl<M> Drop for Held<M> {
    fn drop(&mut self) {
        self.block.seats().insert(self.slot.0, Seat::Released(self.frame.desc.id));
        (self.block.released)(Release { frame: self.frame.desc.id, slot: self.slot });
    }
}

/// A held frame as a device takes it (see [`Lease::binding`]). Plane offsets in the frame's spans are from the
/// mapping's first byte; subtract `held.start` for offsets from the bound range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding<'a> {
    pub base: std::ptr::NonNull<u8>,
    pub mapped_len: usize,
    pub source: SourceId,
    pub generation: Generation,
    pub held: std::ops::Range<usize>,
    lease: std::marker::PhantomData<&'a ()>,
}

/// One frame's planes, held. Clone it to share the hold; the slot is given back when the last clone drops.
pub struct Lease<M = MappedRegion>(Arc<Held<M>>);

/// Process-local identity of one accepted header. Shared by all viewers and
/// cache derivatives. A reconnect can reuse every field of a wire FrameId.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Admission(u64);

impl Admission {
    fn next() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

impl std::fmt::Display for Admission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl<M> Lease<M> {
    pub fn admission(&self) -> Admission {
        self.0.admission
    }

    /// The opening of the block this frame was read from.
    pub fn opening(&self) -> Opening {
        self.0.block.opening
    }
}

impl<M> Clone for Lease<M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<M: Mapping> Lease<M> {
    pub fn frame(&self) -> &HostFrame {
        &self.0.frame
    }

    /// Where a device finds this frame with no copy: the mapping it wraps once per binding (a page-aligned base
    /// and a whole-page length), and the one range of it this lease holds. The device binds at the held
    /// range's start and proves its reads against the held length, so a kernel cannot reach a neighbouring
    /// slot the producer may be writing. The binding borrows the lease: the hold outlives the device's work.
    pub fn binding(&self) -> Option<Binding<'_>> {
        let held = &*self.0;
        let size = (held.frame.desc.size.0.get(), held.frame.desc.size.1.get());
        let mut range: Option<(u64, u64)> = None;
        for (index, span) in held.frame.planes.spans().iter().enumerate() {
            let shape = held.frame.desc.pixels.plane_shape(index, size)?;
            let len = u64::from(span.rows.saturating_sub(1)).checked_mul(u64::from(span.stride))?.checked_add(shape.row_bytes)?;
            let end = span.offset.checked_add(len)?;
            range = Some(range.map_or((span.offset, end), |(start, last)| (start.min(span.offset), last.max(end))));
        }
        let (start, end) = range?;
        let (start, end) = (usize::try_from(start).ok()?, usize::try_from(end).ok()?);
        (end <= held.block.region.mapped_len()).then(|| Binding {
            base: held.block.region.base(),
            mapped_len: held.block.region.mapped_len(),
            source: held.block.source,
            generation: held.block.generation,
            held: start..end,
            lease: std::marker::PhantomData,
        })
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

impl<M: Mapping> continuum_pass::OpeningOwner for Lease<M> {
    type Memory = M;
    fn addressed(&self) -> &continuum_pass::Addressed<M> {
        &self.0.block.region
    }
}
