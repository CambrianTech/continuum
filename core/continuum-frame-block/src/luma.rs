//! A source's ring of recent low-resolution luma, in one small mapped block shared by two processes.
//!
//! The producer ([`LumaWriter`]) writes a reduced Y plane into a slot a few times a second and says which slot
//! on the socket ([`LumaNote`]); a consumer ([`LumaReader`]) reads it where it was written, under a hold that is
//! a count in the block itself: no message gives a slot back. Layout: `continuum_frame::LumaLayout`.
//!
//! Each slot has one hold word in the block: a count of readers, or the writer's mark. The writer takes a slot
//! only when no reader holds it and skips one that is held; a reader takes a hold only while the writer is not
//! in it, and then checks the slot still holds the entry it was told of. So pixels are never read while they
//! are written, with no lock and no wait on either side. A holder may be a device: its hold ends when its work
//! has completed.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use continuum_frame::{Generation, LumaEntry, LumaError, LumaGeometry, LumaLayout, SourceId};
use continuum_host::mapped_region::{MappedRegion, Mapping};

/// The hold word's value while the writer is in the slot. Any lower value is a count of readers.
const WRITING: u32 = 1 << 31;
/// A slot's flags word once its entry is committed; zero while the slot is empty or open, so no note matches
/// an entry that was never committed, whatever sequence and time it names.
const COMMITTED: u64 = 1 << 1;

fn flags(entry: LumaEntry) -> u64 {
    COMMITTED | u64::from(entry.full_frame)
}

#[derive(Debug, thiserror::Error)]
pub enum LumaRingError {
    #[error("the luma ring's layout: {0}")]
    Layout(#[from] LumaError),
    #[error("the luma ring's file: {0}")]
    File(#[from] io::Error),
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
    pub entry: LumaEntry,
}

/// Why an entry was not written. Counted by the producer; the ring is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LumaSkipped {
    #[error("every slot of the luma ring is held by a reader")]
    Held,
}

/// One ring's mapping and layout: the addresses both sides compute the same way.
struct Ring<M> {
    region: M,
    layout: LumaLayout,
}

impl<M: Mapping> Ring<M> {
    /// `slot`'s hold word. `None` for a slot the ring does not have.
    fn hold(&self, slot: u16) -> Option<&AtomicU32> {
        let at = self.layout.control(slot)?;
        // SAFETY: `at` is a control record inside the mapping (the layout's records all end before its pixels,
        // and the mapping is at least the layout's length: checked where the ring is made). The mapping is
        // page-aligned and records are 32 bytes apart, so the word is aligned. It is only ever accessed as an
        // atomic, by this process and the other one. It lives as long as `self`.
        Some(unsafe { AtomicU32::from_ptr(self.region.base().as_ptr().add(at).cast()) })
    }

    /// The address of `slot`'s entry record (three u64: sequence, capture time, flags), after its hold word.
    fn record(&self, slot: u16) -> Option<*mut u64> {
        let at = self.layout.control(slot)?;
        // SAFETY: as in `hold`: inside the mapping, and 8 bytes into a 32-byte record on a page-aligned base.
        Some(unsafe { self.region.base().as_ptr().add(at + 8).cast() })
    }

    fn pixels(&self, slot: u16) -> Option<*mut u8> {
        let at = self.layout.slot(slot)?;
        // SAFETY: the slot's pixels are inside the mapping (layout, as in `hold`).
        Some(unsafe { self.region.base().as_ptr().add(at) })
    }
}

fn fits<M: Mapping>(region: &M, layout: &LumaLayout) -> io::Result<()> {
    if region.mapped_len() < layout.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "the mapping is shorter than the luma ring's layout"));
    }
    Ok(())
}

/// The producer's side of a ring.
pub struct LumaWriter {
    ring: Ring<MappedRegion>,
    path: PathBuf,
    source: SourceId,
    generation: Generation,
    /// The slot after the one last written: the oldest entry, and the first tried.
    next: u16,
    skipped_held: u64,
}

impl LumaWriter {
    /// Make the ring's file and map it. The file is new: a name that exists is refused (`AlreadyExists`), because
    /// a ring an earlier producer left may still be held by readers whose counts are in its hold words. A new
    /// file reads as zeros, and zeros are the empty ring: every hold word free, no entry committed.
    pub fn create(new: NewLumaRing) -> Result<Self, LumaRingError> {
        let layout = LumaLayout::new(new.geometry, continuum_host::page::size()?)?;
        let region = MappedRegion::create_new(&new.path, layout.len())?;
        fits(&region, &layout)?;
        let ring = Ring { region, layout };
        Ok(Self { ring, path: new.path, source: new.source, generation: new.generation, next: 0, skipped_held: 0 })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn layout(&self) -> LumaLayout {
        self.ring.layout
    }

    /// Entries not written because every slot was held.
    pub fn skipped_held(&self) -> u64 {
        self.skipped_held
    }

    /// Open the oldest slot no reader holds, to write the next entry where it will be kept. A held slot is
    /// skipped, never waited for; with every slot held the entry is skipped and counted.
    pub fn open(&mut self) -> Result<LumaOpen<'_>, LumaSkipped> {
        let slots = self.ring.layout.geometry().slots.get();
        // in u32: `next + step` passes u16 for a ring of more than 32,768 slots
        let nth = |step: u16| ((u32::from(self.next) + u32::from(step)) % u32::from(slots)) as u16; // below `slots`, a u16
        let taken = (0..slots).map(nth).find(|slot| {
            self.ring.hold(*slot).is_some_and(|hold| hold.compare_exchange(0, WRITING, Ordering::AcqRel, Ordering::Relaxed).is_ok())
        });
        let Some(slot) = taken else {
            self.skipped_held += 1;
            return Err(LumaSkipped::Held);
        };
        // The slot holds nothing until it is committed: a note for what it held before no longer matches.
        self.record(slot, [0, 0, 0]);
        Ok(LumaOpen { writer: self, slot })
    }

    /// Write one entry from a function handed its Y plane: for a producer that reduces on the CPU.
    pub fn push(&mut self, entry: LumaEntry, fill: impl FnOnce(&mut [u8])) -> Result<LumaNote, LumaSkipped> {
        let mut open = self.open()?;
        fill(open.luma());
        Ok(open.commit(entry))
    }

    fn record(&self, slot: u16, [seq, captured_at, flags]: [u64; 3]) {
        if let Some(record) = self.ring.record(slot) {
            // SAFETY: called only while this writer has the slot's hold word at WRITING (`open`, `commit`), so
            // no reader is in the slot; the three words are inside the mapping and aligned (`Ring::record`).
            unsafe {
                record.write(seq);
                record.add(1).write(captured_at);
                record.add(2).write(flags);
            }
        }
    }
}

/// Where a device finds an open entry's Y plane: the mapping, and the entry's range inside it. It borrows the
/// open slot for as long as the device writes, so the entry cannot be committed, read or abandoned meanwhile.
#[derive(Debug, PartialEq, Eq)]
pub struct LumaBinding<'a> {
    pub base: std::ptr::NonNull<u8>,
    pub mapped_len: usize,
    pub offset: usize,
    pub len: usize,
    open: std::marker::PhantomData<&'a mut ()>,
}

/// One slot open for writing. Nothing reads it until [`LumaOpen::commit`]; dropped uncommitted, the slot stays
/// empty and is the next one opened.
pub struct LumaOpen<'a> {
    writer: &'a mut LumaWriter,
    slot: u16,
}

impl LumaOpen<'_> {
    /// The entry's Y plane to write in place: width x height bytes, tight rows.
    pub fn luma(&mut self) -> &mut [u8] {
        match self.writer.ring.pixels(self.slot) {
            // SAFETY: the slot's hold word is WRITING for as long as this value lives, so no reader holds the
            // slot or can take it; the entry's bytes are inside the mapping (`Ring::pixels`, and `entry_len` is
            // within the slot); `&mut self` is the only access on this side.
            Some(pixels) => unsafe { std::slice::from_raw_parts_mut(pixels, self.writer.ring.layout.entry_len()) },
            None => &mut [],
        }
    }

    /// The same plane for a device that writes it in place. Commit only after the device's work has completed.
    pub fn binding(&mut self) -> Option<LumaBinding<'_>> {
        let ring = &self.writer.ring;
        Some(LumaBinding {
            base: ring.region.base(),
            mapped_len: ring.region.mapped_len(),
            offset: ring.layout.slot(self.slot)?,
            len: ring.layout.entry_len(),
            open: std::marker::PhantomData,
        })
    }

    /// The plane is written: name the entry and let readers in.
    pub fn commit(self, entry: LumaEntry) -> LumaNote {
        let slots = self.writer.ring.layout.geometry().slots.get();
        self.writer.record(self.slot, [entry.seq.0, entry.captured_at.0, flags(entry)]);
        self.writer.next = if self.slot + 1 == slots { 0 } else { self.slot + 1 }; // slot < slots, a u16
        LumaNote { source: self.writer.source, generation: self.writer.generation, slot: self.slot, entry }
        // dropping `self` lets readers in
    }
}

impl Drop for LumaOpen<'_> {
    fn drop(&mut self) {
        if let Some(hold) = self.writer.ring.hold(self.slot) {
            hold.store(0, Ordering::Release);
        }
    }
}

/// Where a consumer finds a ring: what the producer announced.
pub struct AnnouncedLuma {
    pub path: PathBuf,
    pub source: SourceId,
    pub generation: Generation,
    pub geometry: LumaGeometry,
}

/// The consumer's side of a ring. Cheap to clone; the mapping lives while the reader or any hold does.
pub struct LumaReader<M = MappedRegion> {
    ring: Arc<Ring<M>>,
    source: SourceId,
    generation: Generation,
}

impl<M> Clone for LumaReader<M> {
    fn clone(&self) -> Self {
        Self { ring: Arc::clone(&self.ring), source: self.source, generation: self.generation }
    }
}

impl AnnouncedLuma {
    /// Map the announced file, for a consumer that wraps the mapping in its own owner before reading
    /// ([`LumaReader::over`]). Its length is this host's layout of the announced shape.
    pub fn map(&self) -> Result<MappedRegion, LumaRingError> {
        let layout = LumaLayout::new(self.geometry, continuum_host::page::size()?)?;
        Ok(MappedRegion::open(&self.path, layout.len())?)
    }
}

impl LumaReader {
    /// Map the ring the producer announced and read it through the mapping itself.
    pub fn open(announced: AnnouncedLuma) -> Result<Self, LumaRingError> {
        Self::over(announced.map()?, &announced)
    }
}

impl<M: Mapping> LumaReader<M> {
    /// A reader over `mapping`, an owner of the announced ring's mapped file (the block layer's region, whose
    /// memory the node counts). Refused when the mapping is shorter than the announced shape's layout.
    pub fn over(mapping: M, announced: &AnnouncedLuma) -> Result<Self, LumaRingError> {
        let layout = LumaLayout::new(announced.geometry, continuum_host::page::size()?)?;
        fits(&mapping, &layout)?;
        Ok(Self { ring: Arc::new(Ring { region: mapping, layout }), source: announced.source, generation: announced.generation })
    }

    pub fn layout(&self) -> LumaLayout {
        self.ring.layout
    }

    /// Which binding of which source this ring is: the only notes it reads.
    pub fn binding(&self) -> (SourceId, Generation) {
        (self.source, self.generation)
    }

    /// Hold the entry a note names and read it where it lies. `None` when the note is another ring's, or the
    /// slot is being written, or it holds a newer entry by now: the entry is gone, and the next note is newer.
    pub fn hold(&self, note: LumaNote) -> Option<LumaHeld<M>> {
        if (note.source, note.generation) != (self.source, self.generation) {
            return None;
        }
        let hold = self.ring.hold(note.slot)?;
        hold.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |held| (held < WRITING - 1).then_some(held + 1)).ok()?;
        // from here the hold is this value's: dropped on every path out
        let held = LumaHeld { ring: Arc::clone(&self.ring), slot: note.slot, entry: note.entry };
        let record = self.ring.record(note.slot)?;
        // SAFETY: the record is inside the mapping and aligned (`Ring::record`); a reader's hold is counted in
        // the slot's word, so the writer cannot be in the slot, and the record is not being written.
        let stored = unsafe { [record.read(), record.add(1).read(), record.add(2).read()] };
        (stored == [note.entry.seq.0, note.entry.captured_at.0, flags(note.entry)]).then_some(held)
    }
}

/// One entry, held: its Y plane where the producer wrote it. The slot is not written while this lives.
pub struct LumaHeld<M: Mapping = MappedRegion> {
    ring: Arc<Ring<M>>,
    slot: u16,
    entry: LumaEntry,
}

impl<M: Mapping> LumaHeld<M> {
    pub fn entry(&self) -> LumaEntry {
        self.entry
    }

    pub fn geometry(&self) -> LumaGeometry {
        self.ring.layout.geometry()
    }

    /// The entry's Y plane: width x height bytes, tight rows, upright, full range.
    pub fn luma(&self) -> &[u8] {
        match self.ring.pixels(self.slot) {
            // SAFETY: the slot's entry bytes are inside the mapping (`Ring::pixels`), and this hold is counted
            // in the slot's word for as long as `self` lives, so the writer does not write them.
            Some(pixels) => unsafe { std::slice::from_raw_parts(pixels, self.ring.layout.entry_len()) },
            None => &[],
        }
    }
}

impl<M: Mapping> Drop for LumaHeld<M> {
    fn drop(&mut self) {
        if let Some(hold) = self.ring.hold(self.slot) {
            hold.fetch_sub(1, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{CaptureSeq, CaptureTime};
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

    fn push(writer: &mut LumaWriter, seq: u64) -> Result<LumaNote, LumaSkipped> {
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
        assert_eq!(push(&mut writer, 4), Err(LumaSkipped::Held));
        assert_eq!(writer.skipped_held(), 1);
        assert_eq!(also_held.luma(), [3u8; 15]);

        drop((held, also_held));
        let fifth = push(&mut writer, 5).unwrap();
        assert_eq!(reader.hold(fifth).unwrap().luma(), [5u8; 15]);

        // an entry opened and never committed is not readable, and its slot is the next one written
        let mut open = writer.open().unwrap();
        let abandoned = open.slot;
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
        let died_in = open.slot;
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
        assert!(matches!(&restarted, Err(LumaRingError::File(refused)) if refused.kind() == io::ErrorKind::AlreadyExists));
        assert_eq!(held.luma(), [1u8; 15]);
        drop(held);
        assert_eq!(reader.hold(first).map(|held| held.entry()), Some(entry(1)), "its count was left where it was");
    }
}
