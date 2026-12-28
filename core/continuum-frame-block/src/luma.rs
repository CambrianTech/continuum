//! A source's ring of recent low-resolution luma, in one small mapped block shared by two processes.
//!
//! The producer ([`LumaWriter`]) writes a reduced Y plane into a slot a few times a second and says which slot
//! on the socket ([`LumaNote`]); a consumer ([`LumaReader`]) reads it where it was written, under a hold. Layout:
//! `continuum_frame::LumaLayout`; the slots, and who may touch one when: [`crate::slots`].

use std::num::NonZeroU16;
use std::path::{Path, PathBuf};

use continuum_frame::{Generation, LumaEntry, LumaGeometry, LumaLayout, SourceId};
use continuum_host::mapped_region::{MappedRegion, Mapping};

use crate::slots::{Held, Record, RingError, SlotBinding, SlotHeld, SlotOpen, SlotReader, SlotWriter};

type Size = (NonZeroU16, NonZeroU16);

/// Every fact a note states, so a hold matches all of them. The entry's size shares the flag's word.
fn record(entry: LumaEntry, (width, height): Size) -> Record {
    [entry.seq.0, entry.captured_at.0, u64::from(entry.full_frame) | u64::from(width.get()) << 16 | u64::from(height.get()) << 32]
}

fn bytes((width, height): Size) -> usize {
    usize::from(width.get()) * usize::from(height.get())
}

/// A new ring: where its file goes, whose it is, and its shape.
pub struct NewLumaRing {
    pub path: PathBuf,
    pub source: SourceId,
    pub generation: Generation,
    pub geometry: LumaGeometry,
}

/// What the producer says on the socket for each entry it wrote: which ring, which slot, which entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaNote {
    pub source: SourceId,
    pub generation: Generation,
    pub slot: u16,
    /// The entry's own width and height: at most what the ring's geometry holds.
    pub size: (NonZeroU16, NonZeroU16),
    pub entry: LumaEntry,
}

/// The producer's side of a ring.
pub struct LumaWriter {
    slots: SlotWriter,
    layout: LumaLayout,
    path: PathBuf,
    source: SourceId,
    generation: Generation,
}

impl LumaWriter {
    /// Make the ring's file and map it; a name that exists is refused.
    pub fn create(new: NewLumaRing) -> Result<Self, RingError> {
        let layout = LumaLayout::new(new.geometry, continuum_host::page::size()?)?;
        let slots = SlotWriter::create(&new.path, *layout.slots())?;
        Ok(Self { slots, layout, path: new.path, source: new.source, generation: new.generation })
    }

    /// Fill the ring its owner made for this producer alone and `announced` to it. Nothing is created or extended.
    pub fn fill(announced: AnnouncedLuma) -> Result<Self, RingError> {
        let layout = LumaLayout::new(announced.geometry, continuum_host::page::size()?)?;
        let slots = SlotWriter::over(announced.map()?, *layout.slots())?;
        Ok(Self { slots, layout, path: announced.path, source: announced.source, generation: announced.generation })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn layout(&self) -> LumaLayout {
        self.layout
    }

    /// Entries not written because every slot was held.
    pub fn skipped_held(&self) -> u64 {
        self.slots.skipped_held()
    }

    /// Open the oldest slot no reader holds, to write the next entry where it will be kept.
    pub fn open(&mut self) -> Result<LumaOpen<'_>, Held> {
        Ok(LumaOpen { source: self.source, generation: self.generation, geometry: self.layout.geometry(), size: None, open: self.slots.open()? })
    }

    /// Write one entry from a function handed its Y plane: for a producer that reduces on the CPU.
    pub fn push(&mut self, entry: LumaEntry, fill: impl FnOnce(&mut [u8])) -> Result<LumaNote, Held> {
        let mut open = self.open()?;
        fill(open.luma());
        Ok(open.commit(entry))
    }
}

/// One slot open for writing. Nothing reads it until [`LumaOpen::commit`]; dropped uncommitted, the slot stays
/// empty and is the next one opened.
pub struct LumaOpen<'a> {
    open: SlotOpen<'a>,
    geometry: LumaGeometry,
    size: Option<Size>,
    source: SourceId,
    generation: Generation,
}

impl LumaOpen<'_> {
    /// Write an entry of `size` instead of the ring's whole width and height. `false`, and unchanged, when it does not fit.
    #[must_use]
    pub fn sized(&mut self, size: (NonZeroU16, NonZeroU16)) -> bool {
        let fits = self.geometry.holds(size);
        if fits {
            self.size = Some(size);
        }
        fits
    }

    /// The entry's size: the ring's whole width and height unless it was [`sized`](Self::sized).
    fn size(&self) -> Size {
        match self.size {
            Some(size) => size,
            None => (self.geometry.width, self.geometry.height),
        }
    }

    /// The entry's Y plane to write in place: width x height bytes, tight rows.
    pub fn luma(&mut self) -> &mut [u8] {
        let len = bytes(self.size());
        &mut self.open.bytes()[..len] // a slot is the whole geometry's bytes, and `sized` admits no more
    }

    /// The same plane for a device that writes it in place. Commit only after the device's work has completed.
    pub fn binding(&mut self) -> Option<SlotBinding<'_>> {
        self.open.binding()
    }

    /// The plane is written: name the entry and let readers in.
    pub fn commit(self, entry: LumaEntry) -> LumaNote {
        let size = self.size();
        LumaNote { source: self.source, generation: self.generation, slot: self.open.commit(record(entry, size)), size, entry }
    }
}

/// Where a consumer finds a ring: what the producer announced.
#[derive(Clone, Debug)]
pub struct AnnouncedLuma {
    pub path: PathBuf,
    pub source: SourceId,
    pub generation: Generation,
    pub geometry: LumaGeometry,
}

/// The consumer's side of a ring. Cheap to clone; the mapping lives while the reader or any hold does.
pub struct LumaReader<M = MappedRegion> {
    slots: SlotReader<M>,
    layout: LumaLayout,
    source: SourceId,
    generation: Generation,
}

impl<M> Clone for LumaReader<M> {
    fn clone(&self) -> Self {
        Self { slots: self.slots.clone(), ..*self }
    }
}

impl AnnouncedLuma {
    /// Map the announced file, for a consumer that wraps the mapping in its own owner before reading
    /// ([`LumaReader::over`]). Its length is this host's layout of the announced shape.
    pub fn map(&self) -> Result<MappedRegion, RingError> {
        Ok(MappedRegion::open(&self.path, self.len()?)?)
    }

    /// How long its file is: this host's layout of the announced shape.
    pub fn len(&self) -> Result<usize, RingError> {
        Ok(LumaLayout::new(self.geometry, continuum_host::page::size()?)?.slots().len())
    }
}

impl LumaReader {
    /// Map the ring the producer announced and read it through the mapping itself.
    pub fn open(announced: AnnouncedLuma) -> Result<Self, RingError> {
        Self::over(announced.map()?, &announced)
    }
}

impl<M: Mapping> LumaReader<M> {
    /// A reader over `mapping`, an owner of the announced ring's mapped file (the block layer's region, whose
    /// memory the node counts). Refused when the mapping is shorter than the announced shape's layout.
    pub fn over(mapping: M, announced: &AnnouncedLuma) -> Result<Self, RingError> {
        let layout = LumaLayout::new(announced.geometry, continuum_host::page::size()?)?;
        let slots = SlotReader::over(mapping, *layout.slots())?;
        Ok(Self { slots, layout, source: announced.source, generation: announced.generation })
    }

    pub fn layout(&self) -> LumaLayout {
        self.layout
    }

    /// Which binding of which source this ring is: the only notes it reads.
    pub fn binding(&self) -> (SourceId, Generation) {
        (self.source, self.generation)
    }

    /// Hold the entry a note names and read it where it lies. `None` when the note is another ring's, or the
    /// slot is being written, or it holds a newer entry by now: the entry is gone, and the next note is newer.
    pub fn hold(&self, note: LumaNote) -> Option<LumaHeld<M>> {
        let ring = self.layout.geometry();
        // the size arrives from another process: one the slot does not hold is refused before any byte is reached
        if (note.source, note.generation) != (self.source, self.generation) || !ring.holds(note.size) {
            return None;
        }
        let held = self.slots.hold(note.slot, record(note.entry, note.size))?;
        let (width, height) = note.size;
        Some(LumaHeld { held, geometry: LumaGeometry { width, height, slots: ring.slots }, entry: note.entry })
    }
}

/// One entry, held: its Y plane where the producer wrote it. The slot is not written while this lives.
pub struct LumaHeld<M: Mapping = MappedRegion> {
    held: SlotHeld<M>,
    geometry: LumaGeometry,
    entry: LumaEntry,
}

impl<M: Mapping> LumaHeld<M> {
    pub fn entry(&self) -> LumaEntry {
        self.entry
    }

    /// This entry's own width and height, in a ring of so many slots.
    pub fn geometry(&self) -> LumaGeometry {
        self.geometry
    }

    /// The entry's Y plane: width x height bytes, tight rows, upright, full range.
    pub fn luma(&self) -> &[u8] {
        &self.held.bytes()[..bytes((self.geometry.width, self.geometry.height))] // `hold` admitted no more than a slot
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{CaptureSeq, CaptureTime};
    use std::io;
    use std::num::NonZeroU16;

    fn ring(dir: &Path, slots: u16) -> (LumaWriter, LumaReader) {
        let geometry = LumaGeometry {
            width: NonZeroU16::new(5).unwrap(),
            height: NonZeroU16::new(3).unwrap(),
            slots: NonZeroU16::new(slots).unwrap(),
        };
        let (source, generation) = (SourceId(7), Generation(2));
        let path = dir.join("luma");
        let writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).unwrap();
        let reader = LumaReader::open(AnnouncedLuma { path, source, generation, geometry }).unwrap();
        (writer, reader)
    }

    fn entry(seq: u64) -> LumaEntry {
        LumaEntry { seq: CaptureSeq(seq), captured_at: CaptureTime(seq * 200_000), full_frame: seq.is_multiple_of(5) }
    }

    fn push(writer: &mut LumaWriter, seq: u64) -> Result<LumaNote, Held> {
        writer.push(entry(seq), |luma| luma.fill(seq as u8))
    }

    // what this catches: an entry read from the wrong slot or with a neighbour's bytes, a held entry
    // overwritten, and a writer that waits on a reader. Entries are read back where they were written, each
    // its own 15 bytes; while one is held the writer goes round it (the ring of 2 keeps writing in the other
    // slot); with every slot held the entry is skipped and counted; once the holds drop it writes again.
    #[test]
    fn an_entry_is_read_where_it_was_written_and_a_held_one_is_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let (mut writer, reader) = ring(dir.path(), 2);
        let first = push(&mut writer, 1).unwrap();
        let second = push(&mut writer, 2).unwrap();
        assert_ne!(first.slot, second.slot);

        let held = reader.hold(first).unwrap();
        assert_eq!((held.luma(), held.entry()), (&[1u8; 15][..], entry(1)));
        let third = push(&mut writer, 3).unwrap();
        assert_eq!(third.slot, second.slot, "the held slot is gone round");
        assert_eq!(held.luma(), [1u8; 15], "the held entry is as it was");

        let also_held = reader.hold(third).unwrap();
        assert_eq!(push(&mut writer, 4), Err(Held));
        assert_eq!(writer.skipped_held(), 1);
        assert_eq!(also_held.luma(), [3u8; 15]);

        drop((held, also_held));
        let fifth = push(&mut writer, 5).unwrap();
        assert_eq!(reader.hold(fifth).unwrap().luma(), [5u8; 15]);

        // an entry opened and never committed is not readable, and its slot is the next one written
        let mut open = writer.open().unwrap();
        let abandoned = open.open.slot();
        assert_eq!(open.binding().map(|binding| (binding.offset % 64, binding.len)), Some((0, 15)));
        // no note reads an open slot, not even one naming the zeros an uncommitted record holds
        let zeros = LumaEntry { seq: CaptureSeq(0), captured_at: CaptureTime(0), full_frame: false };
        assert!(reader.hold(LumaNote { slot: abandoned, entry: zeros, ..fifth }).is_none());
        open.luma().fill(9);
        drop(open);
        let of_that_slot = [first, third, fifth].into_iter().filter(|note| note.slot == abandoned);
        assert_eq!(of_that_slot.filter_map(|note| reader.hold(note)).count(), 0, "nothing is read from it");
        assert_eq!(push(&mut writer, 6).map(|note| note.slot), Ok(abandoned));
    }

    // what this catches: a reader shown bytes that are not the entry it asked for. A note whose slot has been
    // written again is refused, as is one for a slot being written at that moment, another ring's note, and a
    // slot the ring does not have; and a refused hold leaves no count behind (the writer still takes the slot).
    #[test]
    fn a_note_whose_entry_is_gone_or_being_written_holds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut writer, reader) = ring(dir.path(), 1);
        let old = push(&mut writer, 1).unwrap();
        let during = reader.clone();
        let newer = writer.push(entry(2), |luma| {
            assert!(during.hold(old).is_none(), "the slot is being written");
            luma.fill(2);
        });
        let newer = newer.unwrap();
        assert!(reader.hold(old).is_none(), "the slot holds a newer entry");
        assert!(reader.hold(LumaNote { generation: Generation(3), ..newer }).is_none());
        assert!(reader.hold(LumaNote { slot: 1, ..newer }).is_none());
        let other_flag = LumaEntry { full_frame: !newer.entry.full_frame, ..newer.entry };
        assert!(reader.hold(LumaNote { entry: other_flag, ..newer }).is_none(), "every stated fact must match");
        assert_eq!(push(&mut writer, 3).map(|note| note.slot), Ok(0), "no refused hold left a count");
    }

    // what this catches: a held entry changed because its producer died, and a restarted producer taking over
    // the ring the dead one left: making a ring over that file would call every slot free, the held ones too, so
    // its writer would write under a reader, and that reader's drop would take the slot's count below zero (card
    // 220b863c). The producer dies inside a slot, half an entry written and nothing committed: what is held
    // reads as it was, entries committed before are still held anew, no note reads the slot it died in, a
    // successor is refused the file, and the refusal leaves every count where it was.
    #[test]
    fn a_writer_that_dies_mid_entry_leaves_what_is_held_whole_and_its_ring_to_no_successor() {
        let dir = tempfile::tempdir().unwrap();
        let (mut dying, reader) = ring(dir.path(), 3);
        let (first, second) = (push(&mut dying, 1).unwrap(), push(&mut dying, 2).unwrap());
        let held = reader.hold(first).unwrap();
        let mut open = dying.open().unwrap();
        let died_in = open.open.slot();
        open.luma()[..8].fill(9);
        std::mem::forget(open); // no drop ran: the slot's word is still the writer's mark
        drop(dying);

        assert_eq!(held.luma(), [1u8; 15], "what is held is as it was");
        assert_eq!(reader.hold(second).map(|held| held.luma().to_vec()), Some(vec![2u8; 15]));
        let zeros = LumaEntry { seq: CaptureSeq(0), captured_at: CaptureTime(0), full_frame: false };
        for unfinished in [zeros, entry(3)] {
            assert!(reader.hold(LumaNote { slot: died_in, entry: unfinished, ..first }).is_none());
        }

        let restarted = LumaWriter::create(NewLumaRing {
            path: dir.path().join("luma"),
            source: SourceId(7),
            generation: Generation(3),
            geometry: reader.layout().geometry(),
        });
        assert!(matches!(&restarted, Err(RingError::File(refused)) if refused.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(held.luma(), [1u8; 15]);
        drop(held);
        assert_eq!(reader.hold(first).map(|held| held.entry()), Some(entry(1)), "its count was left where it was");
    }

    // what this catches (eac427a2): a ring its owner made read by the producer as anything but empty, or filled where its
    // owner does not read.
    #[test]
    fn a_producer_fills_the_ring_its_owner_made() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let side = |n: u16| NonZeroU16::new(n).ok_or("a size");
        let geometry = LumaGeometry { width: side(5)?, height: side(3)?, slots: side(2)? };
        let granted = AnnouncedLuma { path: dir.path().join("granted"), source: SourceId(7), generation: Generation(2), geometry };
        assert!(LumaWriter::fill(granted.clone()).is_err(), "its owner makes it first");
        let layout = LumaLayout::new(geometry, continuum_host::page::size()?)?;
        let reader = LumaReader::over(MappedRegion::create_new(&granted.path, layout.slots().len())?, &granted)?;
        let mut producer = LumaWriter::fill(granted)?;
        let (first, second) = (push(&mut producer, 1)?, push(&mut producer, 2)?);
        assert_ne!(first.slot, second.slot, "both slots were free");
        for (note, seq) in [(first, 1), (second, 2)] {
            assert_eq!(reader.hold(note).ok_or("held")?.luma(), [seq; 15]);
        }
        Ok(())
    }
}
