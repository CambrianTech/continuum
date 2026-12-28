//! A voice's ring of recent samples, in one mapped block: whoever speaks writes each span once, and every listener reads
//! it where it lies (SAGE-MEDIA.md, "Speech: deliver ordered sample spans per speaker").
//!
//! The speaker ([`VoiceWriter`]) counts sample frames, and the count moves on before a span can be dropped. So a span no
//! slot was free for, one a listener came too late for and one lost on the way are all read the same way: the next
//! span's first is not the number the listener expected (`continuum_frame::Heard`). A slow listener loses spans of its own
//! and delays nobody: the speaker goes round what it holds. Layout: `continuum_frame::VoiceLayout`; the slots, and who may
//! touch one when: [`crate::slots`].

use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use continuum_frame::{CaptureTime, Generation, SourceId, Span, VoiceGeometry, VoiceLayout};
use continuum_host::mapped_region::{MappedRegion, Mapping};

use crate::opening::Opening;
use crate::slots::{Record, RingError, SlotHeld, SlotOpen, SlotReader, SlotWriter};

fn record(span: Span) -> Record {
    [span.first, span.captured_at.0, u64::from(span.frames.get()) << 32]
}

/// A new ring, or one announced: where its file is, whose it is, and its shape. One opening of one voice.
#[derive(Clone, Debug)]
pub struct VoiceRing {
    pub path: PathBuf,
    pub source: SourceId,
    pub generation: Generation,
    pub geometry: VoiceGeometry,
}

impl VoiceRing {
    fn layout(&self) -> Result<VoiceLayout, RingError> {
        Ok(VoiceLayout::new(self.geometry, continuum_host::page::size()?)?)
    }

    /// The bytes of its file: what its maker claims before a speaker writes.
    pub fn bytes(&self) -> Result<usize, RingError> {
        Ok(self.layout()?.slots().len())
    }

    /// Map the announced file, for a listener that wraps the mapping in its own owner before reading
    /// ([`VoiceReader::over`]).
    pub fn map(&self) -> Result<MappedRegion, RingError> {
        Ok(MappedRegion::open(&self.path, self.layout()?.slots().len())?)
    }
}

/// What a speaker says of each span it wrote: which voice, which slot, which samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceNote {
    pub source: SourceId,
    pub generation: Generation,
    pub slot: u16,
    pub span: Span,
}

/// Why a span was not written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unsaid {
    /// The count has passed it, so every listener will know.
    #[error("every slot of the voice ring is held by a listener: {0:?} is not kept")]
    Held(Span),
    #[error("a span of {asked} sample frames in a ring whose longest is {longest}")]
    Longer { asked: u16, longest: u16 },
}

/// The speaker's side.
pub struct VoiceWriter {
    slots: SlotWriter,
    ring: VoiceRing,
    /// The next sample frame's number.
    next: u64,
}

impl VoiceWriter {
    /// Make the ring's file and map it; a name that exists is refused.
    pub fn create(ring: VoiceRing) -> Result<Self, RingError> {
        let slots = SlotWriter::create(&ring.path, *ring.layout()?.slots())?;
        Ok(Self { slots, ring, next: 0 })
    }

    /// Fill the ring its owner made for this speaker alone and announced to it. Nothing is created or extended.
    pub fn fill(ring: VoiceRing) -> Result<Self, RingError> {
        let slots = SlotWriter::over(ring.map()?, *ring.layout()?.slots())?;
        Ok(Self { slots, ring, next: 0 })
    }

    /// What a listener opens it by.
    pub fn ring(&self) -> &VoiceRing {
        &self.ring
    }

    pub fn path(&self) -> &Path {
        &self.ring.path
    }

    /// The number the next sample frame gets.
    pub fn next(&self) -> u64 {
        self.next
    }

    /// Open the next span, of `frames` sample frames whose first was captured at `captured_at`, to write it where it will
    /// be read. They are counted now: whatever becomes of the span, the one after it starts past it.
    pub fn open(&mut self, frames: NonZeroU16, captured_at: CaptureTime) -> Result<VoiceOpen<'_>, Unsaid> {
        let VoiceGeometry { span: longest, channels, .. } = self.ring.geometry;
        if frames > longest {
            return Err(Unsaid::Longer { asked: frames.get(), longest: longest.get() });
        }
        let span = Span { first: self.next, frames, captured_at };
        self.next = span.end();
        let open = self.slots.open().map_err(|_| Unsaid::Held(span))?;
        Ok(VoiceOpen { open, span, channels, source: self.ring.source, generation: self.ring.generation })
    }
}

/// How many bytes of its slot a span has: at most the slot's, since no span is longer than the ring's longest.
fn bytes_of(span: Span, channels: NonZeroU16) -> usize {
    usize::from(span.frames.get()) * usize::from(channels.get()) * size_of::<i16>()
}

/// One span open for writing. No listener reads it until [`VoiceOpen::commit`]; dropped uncommitted, it is unsaid and
/// its numbers are passed.
pub struct VoiceOpen<'a> {
    open: SlotOpen<'a>,
    span: Span,
    channels: NonZeroU16,
    source: SourceId,
    generation: Generation,
}

impl VoiceOpen<'_> {
    /// Its samples to write in place, interleaved.
    pub fn samples(&mut self) -> &mut [i16] {
        let len = bytes_of(self.span, self.channels);
        match self.open.bytes().get_mut(..len) {
            // SAFETY: a slot starts on a 64-byte boundary of a page-aligned mapping, so it is aligned for `i16`; `len` is
            // whole samples inside the slice; every bit pattern is an `i16`; the borrow is `self`'s.
            Some(bytes) => unsafe { std::slice::from_raw_parts_mut(bytes.as_mut_ptr().cast(), len / size_of::<i16>()) },
            None => &mut [],
        }
    }

    /// The samples are written: name the span and let listeners in.
    pub fn commit(self) -> VoiceNote {
        let Self { open, span, source, generation, .. } = self;
        VoiceNote { source, generation, slot: open.commit(record(span)), span }
    }
}

/// A listener's side of a voice. Cheap to clone; the mapping lives while the reader or any hold does.
pub struct VoiceReader<M = MappedRegion> {
    slots: SlotReader<M>,
    source: SourceId,
    generation: Generation,
    geometry: VoiceGeometry,
    opening: Opening,
}

impl<M> Clone for VoiceReader<M> {
    fn clone(&self) -> Self {
        Self { slots: self.slots.clone(), ..*self }
    }
}

impl<M: Mapping> VoiceReader<M> {
    /// A reader over `mapping`, an owner of the announced ring's mapped file ([`VoiceRing::map`]).
    pub fn over(mapping: M, announced: &VoiceRing) -> Result<Self, RingError> {
        let slots = SlotReader::over(mapping, *announced.layout()?.slots())?;
        Ok(Self { slots, source: announced.source, generation: announced.generation, geometry: announced.geometry, opening: Opening::next() })
    }

    pub fn geometry(&self) -> VoiceGeometry {
        self.geometry
    }

    /// Which binding of which source this ring is: the only notes it reads.
    pub fn binding(&self) -> (SourceId, Generation) {
        (self.source, self.generation)
    }

    /// The opening this reader, and every clone of it, is.
    pub fn opening(&self) -> Opening {
        self.opening
    }

    /// Hold the span a note names and read it where it lies. `None` when the note is another opening's, or the span is
    /// gone: it was written over, and the next one held will say what was missed.
    pub fn hold(&self, note: VoiceNote) -> Option<VoiceHeld<M>> {
        if (note.source, note.generation) != (self.source, self.generation) {
            return None;
        }
        let held = self.slots.hold(note.slot, record(note.span))?;
        Some(VoiceHeld { held, span: note.span, channels: self.geometry.channels })
    }
}

/// One span, held: its samples where the speaker wrote them, for as long as this lives.
pub struct VoiceHeld<M: Mapping = MappedRegion> {
    held: SlotHeld<M>,
    span: Span,
    channels: NonZeroU16,
}

impl<M: Mapping> VoiceHeld<M> {
    pub fn span(&self) -> Span {
        self.span
    }

    /// Its samples, interleaved.
    pub fn samples(&self) -> &[i16] {
        let len = bytes_of(self.span, self.channels);
        match self.held.bytes().get(..len) {
            // SAFETY: as in `VoiceOpen::samples`; nothing writes the slot while it is held.
            Some(bytes) => unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast(), len / size_of::<i16>()) },
            None => &[],
        }
    }
}

impl<M: Mapping> continuum_frame::Laid for VoiceHeld<M> {
    fn samples(&self) -> &[i16] {
        VoiceHeld::samples(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{Follows, Heard, Unheard};
    use std::num::NonZeroU32;

    fn ring(dir: &Path, slots: u16) -> (VoiceWriter, VoiceReader) {
        let geometry = VoiceGeometry {
            rate: NonZeroU32::new(16_000).unwrap(),
            channels: NonZeroU16::new(2).unwrap(),
            span: NonZeroU16::new(8).unwrap(),
            slots: NonZeroU16::new(slots).unwrap(),
        };
        let writer = VoiceWriter::create(VoiceRing { path: dir.join("voice"), source: SourceId(4), generation: Generation(1), geometry }).unwrap();
        let reader = VoiceReader::over(writer.ring().map().unwrap(), writer.ring()).unwrap();
        (writer, reader)
    }

    /// Say `frames` sample frames, every sample `value`.
    fn say(writer: &mut VoiceWriter, frames: u16, value: i16) -> Result<VoiceNote, Unsaid> {
        let mut open = writer.open(NonZeroU16::new(frames).unwrap(), CaptureTime(0))?;
        open.samples().fill(value);
        Ok(open.commit())
    }

    // what this catches: samples copied, cut or read past their span, and lost speech nobody is told of. A short span is
    // its own samples only; one listener holding everything costs the speaker the spans it had no slot for, never what is
    // held; and the next span heard says exactly which sample frames were lost.
    #[test]
    fn a_voice_is_heard_where_it_was_said_and_a_loss_is_told_by_the_count() {
        let dir = tempfile::tempdir().unwrap();
        let (mut writer, reader) = ring(dir.path(), 2);
        let mut heard = Heard::from(0);
        let first = say(&mut writer, 8, 11).unwrap();
        let second = say(&mut writer, 3, -12).unwrap();
        let held = [first, second].map(|note| reader.hold(note).unwrap());
        assert_eq!((held[0].samples(), held[1].samples()), (&[11i16; 16][..], &[-12i16; 6][..]));
        assert!(held.iter().all(|held| heard.follow(held.span()) == Follows::On));

        let Err(Unsaid::Held(lost)) = say(&mut writer, 8, 13) else { panic!("test: both slots are held") };
        assert_eq!((lost.first, held[0].samples()), (11, &[11i16; 16][..]));
        assert!(writer.open(NonZeroU16::new(1).unwrap(), CaptureTime(0)).is_err(), "still held, and counted all the same");
        drop(held);
        drop(writer.open(NonZeroU16::new(2).unwrap(), CaptureTime(0)).unwrap()); // begun, and never said
        let next = say(&mut writer, 8, 14).unwrap();
        assert_eq!(heard.follow(reader.hold(next).unwrap().span()), Follows::After(Unheard { expected: 11, next: 22 }));
        let longer = NonZeroU16::new(9).unwrap();
        assert!(matches!(writer.open(longer, CaptureTime(0)), Err(Unsaid::Longer { asked: 9, longest: 8 })));
        assert_eq!(say(&mut writer, 1, 0).unwrap().span.first, 30, "a span never begun is not counted");
    }

    // what this catches: a listener that came too late given other samples than the ones it was told of, or one opening's
    // note read in another.
    #[test]
    fn a_span_written_over_is_gone_and_another_openings_note_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut writer, reader) = ring(dir.path(), 1);
        let late = say(&mut writer, 8, 1).unwrap();
        let newer = say(&mut writer, 8, 2).unwrap();
        assert!(reader.hold(late).is_none());
        assert!(reader.hold(VoiceNote { generation: Generation(2), ..newer }).is_none());
        assert_eq!(reader.hold(newer).map(|held| held.samples().to_vec()), Some(vec![2; 16]));
        assert!(say(&mut writer, 8, 3).is_ok(), "no refused hold left a count");
    }
}
