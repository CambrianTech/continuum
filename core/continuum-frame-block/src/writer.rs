//! The producer's half: one file-backed block of equal slots, and the table of which slots a reader still holds.
//!
//! A frame is copied once, each plane whole with the stride its decoder gave it, into a slot nobody holds. When
//! every slot is held the NEW frame is the one skipped and counted: a held slot is never written again until the
//! exact frame in it is released.

use crate::header::{BlockFrame, Release, Slot};
use crate::reader::Announced;
use continuum_frame::{
    CaptureSeq, CaptureTime, Device, FrameId, Generation, HostPlanes, Pixels, PlaneSpan, PlanesError, Rotation,
    SourceId, SurfaceDesc,
};
use continuum_host::mapped_region::MappedRegion;
use std::io;
use std::num::NonZeroU32;
use std::path::{Path, PathBuf};

/// Planes start on this boundary inside a slot, so a reader may load them with aligned vector reads.
const PLANE_ALIGN: u64 = 64;

/// One plane as its decoder holds it: `stride` bytes from one row's start to the next.
#[derive(Clone, Copy, Debug)]
pub struct Plane<'a> {
    pub bytes: &'a [u8],
    pub stride: u32,
}

/// One decoded frame to place in the block.
#[derive(Clone, Copy, Debug)]
pub struct Shot<'a> {
    pub seq: CaptureSeq,
    pub captured_at: CaptureTime,
    pub size: (NonZeroU32, NonZeroU32),
    pub rotation: Rotation,
    pub pixels: Pixels,
    pub planes: &'a [Plane<'a>],
}

/// What a new block is made of.
#[derive(Clone, Debug)]
pub struct NewBlock {
    pub path: PathBuf,
    pub source: SourceId,
    pub generation: Generation,
    /// Bytes one frame may take: [`slot_bytes`] of the frames this block is for.
    pub slot_len: u64,
    pub slots: u8,
}

impl NewBlock {
    /// How long its file is. The mapping is whole pages: a device that wraps the block with no copy takes whole pages
    /// only (three tight 1280x720 slots end 2,048 bytes into a 16 KiB page). Only the mapped length is rounded; slots and
    /// offsets are where they were, and the tail past the last slot is never written or named.
    pub fn len(&self) -> io::Result<usize> {
        let refused = |why| io::Error::new(io::ErrorKind::InvalidInput, why);
        self.slot_len
            .checked_mul(u64::from(self.slots))
            .and_then(|len| usize::try_from(len).ok())
            .filter(|len| *len > 0)
            .ok_or_else(|| refused("a frame block of no slots or no bytes"))?
            .checked_next_multiple_of(continuum_host::page::size()?)
            .ok_or_else(|| refused("a frame block longer than this address space"))
    }
}

/// Why a frame was not placed. None of them writes anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Skipped {
    #[error("every slot is still held by a reader")]
    Held,
    #[error("the frame needs {needs} bytes and a slot is {slot}: the block is for a smaller frame")]
    Larger { needs: u64, slot: u64 },
    #[error("plane {plane} holds {given} bytes, its layout needs {needs}")]
    Short { plane: usize, given: usize, needs: u64 },
    #[error("the frame's planes do not fit its own layout: {0}")]
    Layout(PlanesError),
}

/// What the block did since it was made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub written: u64,
    /// Frames skipped because every slot was held: the number that says the block has too few slots.
    pub skipped_held: u64,
    /// Releases that named no frame a slot holds (late, repeated, or for another binding). They free nothing.
    pub stale_releases: u64,
}

/// The bytes a frame of this layout takes in a slot, each plane aligned, with the strides its decoder uses.
pub fn slot_bytes(pixels: Pixels, size: (NonZeroU32, NonZeroU32), strides: &[u32]) -> Option<u64> {
    let mut total = 0u64;
    for (plane, stride) in strides.iter().enumerate().take(pixels.planes()) {
        let shape = pixels.plane_shape(plane, (size.0.get(), size.1.get()))?;
        let bytes = u64::from(shape.rows.saturating_sub(1))
            .checked_mul(u64::from(*stride))?
            .checked_add(shape.row_bytes)?;
        total = total.checked_add(bytes)?.checked_next_multiple_of(PLANE_ALIGN)?;
    }
    (strides.len() == pixels.planes()).then_some(total)
}

pub struct Writer {
    region: MappedRegion,
    path: PathBuf,
    source: SourceId,
    generation: Generation,
    slot_len: u64,
    held: Vec<Option<CaptureSeq>>,
    counts: Counts,
}

impl Writer {
    /// Make the block's file and map it. The file is new: a name that exists is refused (`AlreadyExists`),
    /// because a file an earlier producer left may still be mapped by a reader holding frames in the slots this
    /// table starts out calling free. It is sparse: a slot costs memory and drive only once written.
    pub fn create(new: NewBlock) -> io::Result<Self> {
        Ok(Self::empty(MappedRegion::create_new(&new.path, new.len()?)?, new))
    }

    /// Fill the block its owner made for this producer alone and `announced` to it. Nothing is created or extended, and
    /// a file too short for the slots it is said to have is refused.
    pub fn fill(announced: Announced) -> io::Result<Self> {
        let holds = announced.slot_len.checked_mul(u64::from(announced.slots)).is_some_and(|slots| (1..=announced.len).contains(&slots));
        if !holds {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a frame block that does not hold its slots"));
        }
        let region = announced.map()?;
        let Announced { path, slot_len, slots, source, generation, .. } = announced;
        Ok(Self::empty(region, NewBlock { path, source, generation, slot_len, slots }))
    }

    /// Over `region`, with no frame in any slot.
    fn empty(region: MappedRegion, new: NewBlock) -> Self {
        Self {
            region,
            path: new.path,
            source: new.source,
            generation: new.generation,
            slot_len: new.slot_len,
            held: vec![None; usize::from(new.slots)],
            counts: Counts::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn generation(&self) -> Generation {
        self.generation
    }

    /// The block's whole length: what its owner accounts for, written or not.
    pub fn mapped_len(&self) -> u64 {
        self.region.len() as u64
    }

    /// This block as a reader is told of it.
    pub fn announced(&self) -> Announced {
        Announced { path: self.path.clone(), len: self.mapped_len(), slot_len: self.slot_len, slots: self.held.len() as u8, source: self.source, generation: self.generation } // as many as `NewBlock::slots`, a u8
    }

    pub fn counts(&self) -> Counts {
        self.counts
    }

    /// Copy `shot`'s planes into a slot nobody holds and say where they are. The slot is the reader's until it
    /// releases this exact frame.
    pub fn write(&mut self, shot: &Shot<'_>) -> Result<BlockFrame, Skipped> {
        let desc = SurfaceDesc {
            id: FrameId { source: self.source, generation: self.generation, seq: shot.seq },
            captured_at: shot.captured_at,
            size: shot.size,
            rotation: shot.rotation,
            device: Device(0),
            pixels: shot.pixels,
        };
        let size = (shot.size.0.get(), shot.size.1.get());
        let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        let mut lens = [0usize; 3];
        let mut needs = 0u64;
        let count = shot.pixels.planes();
        if shot.planes.len() != count {
            return Err(Skipped::Layout(PlanesError::Count { expected: count, given: shot.planes.len() }));
        }
        for (plane, given) in shot.planes.iter().enumerate().take(count) {
            let shape = shot
                .pixels
                .plane_shape(plane, size)
                .ok_or(Skipped::Layout(PlanesError::Count { expected: shot.pixels.planes(), given: shot.planes.len() }))?;
            let bytes = u64::from(shape.rows.saturating_sub(1))
                .checked_mul(u64::from(given.stride))
                .and_then(|before| before.checked_add(shape.row_bytes))
                .ok_or(Skipped::Layout(PlanesError::Overflow { plane }))?;
            let len = usize::try_from(bytes).map_err(|_| Skipped::Layout(PlanesError::Overflow { plane }))?;
            if given.bytes.len() < len {
                return Err(Skipped::Short { plane, given: given.bytes.len(), needs: bytes });
            }
            spans[plane] = PlaneSpan { offset: needs, stride: given.stride, rows: shape.rows };
            lens[plane] = len;
            needs = needs
                .checked_add(bytes)
                .and_then(|end| end.checked_next_multiple_of(PLANE_ALIGN))
                .ok_or(Skipped::Layout(PlanesError::Overflow { plane }))?;
        }
        if needs > self.slot_len {
            return Err(Skipped::Larger { needs, slot: self.slot_len });
        }
        let Some(free) = self.held.iter().position(Option::is_none) else {
            self.counts.skipped_held += 1;
            return Err(Skipped::Held);
        };
        let base = self.slot_len * free as u64; // inside the block: free < slots, and create() checked slots x slot_len
        spans.iter_mut().take(count).for_each(|span| span.offset += base);
        // the same check the reader makes, before a byte is written or a header sent
        HostPlanes::new(&desc, &spans[..count], self.mapped_len()).map_err(Skipped::Layout)?;
        let block = self.region.as_ptr();
        for ((span, len), given) in spans.iter().zip(lens).zip(shot.planes).take(count) {
            let start = span.offset as usize; // below mapped_len, which is a usize: HostPlanes::new just checked it
            // SAFETY: start..start + len is inside the mapping (HostPlanes::new checked every span against the
            // mapped length just above) and inside slot `free`, which no reader holds; `given.bytes` is at least
            // `len` long (checked in the loop above) and is the caller's memory, never this mapping. Only this
            // range is written: no reference is formed over the slots a reader holds.
            unsafe { std::ptr::copy_nonoverlapping(given.bytes.as_ptr(), block.as_ptr().add(start), len) };
        }
        let frame = BlockFrame::new(desc, Slot(free as u8), &spans[..count]) // free < slots, a u8
            .ok_or(Skipped::Layout(PlanesError::Count { expected: shot.pixels.planes(), given: count }))?;
        self.held[free] = Some(shot.seq);
        self.counts.written += 1;
        Ok(frame)
    }

    /// The reader is done with a frame. Its slot is freed only if that exact frame is what the slot holds; any
    /// other release is counted and frees nothing.
    pub fn release(&mut self, release: Release) -> bool {
        let named = FrameId { source: self.source, generation: self.generation, seq: release.frame.seq };
        let slot = self.held.get_mut(usize::from(release.slot.0));
        match slot {
            Some(held) if release.frame == named && *held == Some(release.frame.seq) => {
                *held = None;
                true
            }
            _ => {
                self.counts.stale_releases += 1;
                false
            }
        }
    }

    /// End the block: its name is removed, and its memory goes when this side and every reader have unmapped.
    pub fn retire(self) -> io::Result<()> {
        let Self { region, path, .. } = self;
        drop(region);
        std::fs::remove_file(path)
    }
}
