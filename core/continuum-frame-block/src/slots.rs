//! A ring of equal slots in one mapped block shared by two processes. What an entry is belongs to the ring made of it
//! ([`crate::luma`], [`crate::voice`]); who may touch a slot, and when, is decided here, once.
//!
//! Each slot has one hold word in the block: a count of readers, or the writer's mark. The writer takes a slot
//! only when no reader holds it and skips one that is held; a reader takes a hold only while the writer is not
//! in it, and then checks the slot still holds the entry it was told of. So bytes are never read while they
//! are written, with no lock and no wait on either side, and no message gives a slot back. A holder may be a device: its
//! hold ends when its work has completed.

use std::io;
use std::path::Path;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use continuum_frame::{SlotLayout, SlotsError};
use continuum_host::mapped_region::{MappedRegion, Mapping};

/// The hold word's value while the writer is in the slot. Any lower value is a count of readers.
const WRITING: u32 = 1 << 31;
/// Set in a record's last word once its entry is committed; the record is zero while the slot is empty or open, so no
/// note matches an entry that was never committed, whatever it names. A ring leaves this bit of its own word clear.
const COMMITTED: u64 = 1 << 1;

#[derive(Debug, thiserror::Error)]
pub enum RingError {
    #[error("the ring's layout: {0}")]
    Layout(#[from] SlotsError),
    #[error("the ring's file: {0}")]
    File(#[from] io::Error),
}

/// Why an entry was not written. Counted by the producer; the ring is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("every slot of the ring is held by a reader")]
pub struct Held;

/// What a slot holds, as the ring made of the slots says it in three words. Bit 1 of the last is this layer's.
pub(crate) type Record = [u64; 3];

fn committed([a, b, c]: Record) -> Record {
    [a, b, c | COMMITTED]
}

/// One ring's mapping and layout: the addresses both sides compute the same way.
struct Slots<M> {
    region: M,
    layout: SlotLayout,
}

impl<M: Mapping> Slots<M> {
    fn over(region: M, layout: SlotLayout) -> io::Result<Self> {
        if region.mapped_len() < layout.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "the mapping is shorter than the ring's layout"));
        }
        Ok(Self { region, layout })
    }

    /// `slot`'s hold word. `None` for a slot the ring does not have.
    fn hold(&self, slot: u16) -> Option<&AtomicU32> {
        let at = self.layout.control(slot)?;
        // SAFETY: `at` is a control record inside the mapping (the layout's records all end before its bytes, and the
        // mapping is at least the layout's length: `over`). The mapping is page-aligned and records are 64 bytes apart,
        // so the word is aligned. It is only ever accessed as an atomic, by this process and the other one. It lives as
        // long as `self`.
        Some(unsafe { AtomicU32::from_ptr(self.region.base().as_ptr().add(at).cast()) })
    }

    /// The address of `slot`'s record, after its hold word.
    fn record(&self, slot: u16) -> Option<*mut u64> {
        let at = self.layout.control(slot)?;
        // SAFETY: as in `hold`: inside the mapping, and 8 bytes into a 64-byte record on a page-aligned base.
        Some(unsafe { self.region.base().as_ptr().add(at + 8).cast() })
    }

    fn bytes(&self, slot: u16) -> Option<*mut u8> {
        let at = self.layout.slot(slot)?;
        // SAFETY: the slot's bytes are inside the mapping (layout, as in `hold`).
        Some(unsafe { self.region.base().as_ptr().add(at) })
    }
}

/// The producer's side.
pub(crate) struct SlotWriter {
    slots: Slots<MappedRegion>,
    /// The slot after the one last written: the oldest entry, and the first tried.
    next: u16,
    skipped_held: u64,
}

impl SlotWriter {
    /// Make the ring's file and map it. The file is new: a name that exists is refused (`AlreadyExists`), because
    /// a ring an earlier producer left may still be held by readers whose counts are in its hold words. A new
    /// file reads as zeros, and zeros are the empty ring: every hold word free, no entry committed.
    pub(crate) fn create(path: &Path, layout: SlotLayout) -> io::Result<Self> {
        Self::over(MappedRegion::create_new(path, layout.len())?, layout)
    }

    /// Fill `ring`, a new file its owner made for this producer alone: zeros, so the empty ring.
    pub(crate) fn over(ring: MappedRegion, layout: SlotLayout) -> io::Result<Self> {
        Ok(Self { slots: Slots::over(ring, layout)?, next: 0, skipped_held: 0 })
    }

    pub(crate) fn skipped_held(&self) -> u64 {
        self.skipped_held
    }

    /// Open the oldest slot no reader holds, to write the next entry where it will be kept. A held slot is
    /// skipped, never waited for; with every slot held the entry is skipped and counted.
    pub(crate) fn open(&mut self) -> Result<SlotOpen<'_>, Held> {
        let slots = self.slots.layout.slots().get();
        // in u32: `next + step` passes u16 for a ring of more than 32,768 slots
        let nth = |step: u16| ((u32::from(self.next) + u32::from(step)) % u32::from(slots)) as u16; // below `slots`, a u16
        let taken = (0..slots).map(nth).find(|slot| {
            self.slots.hold(*slot).is_some_and(|hold| hold.compare_exchange(0, WRITING, Ordering::AcqRel, Ordering::Relaxed).is_ok())
        });
        let Some(slot) = taken else {
            self.skipped_held += 1;
            return Err(Held);
        };
        // The slot holds nothing until it is committed: a note for what it held before no longer matches.
        self.record(slot, [0, 0, 0]);
        Ok(SlotOpen { writer: self, slot })
    }

    fn record(&self, slot: u16, words: Record) {
        if let Some(record) = self.slots.record(slot) {
            // SAFETY: called only while this writer has the slot's hold word at WRITING (`open`, `commit`), so
            // no reader is in the slot; the three words are inside the mapping and aligned (`Slots::record`).
            unsafe { record.cast::<Record>().write(words) }
        }
    }
}

/// Where a device finds an open entry's bytes: the mapping, and the entry's range inside it. It borrows the
/// open slot for as long as the device writes, so the entry cannot be committed, read or abandoned meanwhile.
#[derive(Debug, PartialEq, Eq)]
pub struct SlotBinding<'a> {
    pub base: NonNull<u8>,
    pub mapped_len: usize,
    pub offset: usize,
    pub len: usize,
    open: std::marker::PhantomData<&'a mut ()>,
}

/// One slot open for writing. Nothing reads it until [`SlotOpen::commit`]; dropped uncommitted, the slot stays
/// empty and is the next one opened.
pub(crate) struct SlotOpen<'a> {
    writer: &'a mut SlotWriter,
    slot: u16,
}

impl SlotOpen<'_> {
    #[cfg(test)]
    pub(crate) fn slot(&self) -> u16 {
        self.slot
    }

    /// The entry's bytes to write in place.
    pub(crate) fn bytes(&mut self) -> &mut [u8] {
        match self.writer.slots.bytes(self.slot) {
            // SAFETY: the slot's hold word is WRITING for as long as this value lives, so no reader holds the
            // slot or can take it; the entry's bytes are inside the mapping (`Slots::bytes`, and `entry_len` is
            // within the slot); `&mut self` is the only access on this side.
            Some(bytes) => unsafe { std::slice::from_raw_parts_mut(bytes, self.writer.slots.layout.entry_len()) },
            None => &mut [],
        }
    }

    /// The same bytes for a device that writes them in place. Commit only after the device's work has completed.
    pub(crate) fn binding(&mut self) -> Option<SlotBinding<'_>> {
        let slots = &self.writer.slots;
        Some(SlotBinding {
            base: slots.region.base(),
            mapped_len: slots.region.mapped_len(),
            offset: slots.layout.slot(self.slot)?,
            len: slots.layout.entry_len(),
            open: std::marker::PhantomData,
        })
    }

    /// The bytes are written: say what the slot holds and let readers in. Which slot it is.
    pub(crate) fn commit(self, record: Record) -> u16 {
        let slots = self.writer.slots.layout.slots().get();
        self.writer.record(self.slot, committed(record));
        self.writer.next = if self.slot + 1 == slots { 0 } else { self.slot + 1 }; // slot < slots, a u16
        self.slot
        // dropping `self` lets readers in
    }
}

impl Drop for SlotOpen<'_> {
    fn drop(&mut self) {
        if let Some(hold) = self.writer.slots.hold(self.slot) {
            hold.store(0, Ordering::Release);
        }
    }
}

/// The consumer's side. Cheap to clone; the mapping lives while the reader or any hold does.
pub(crate) struct SlotReader<M>(Arc<Slots<M>>);

impl<M> Clone for SlotReader<M> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<M: Mapping> SlotReader<M> {
    /// A reader over `mapping`, an owner of the ring's mapped file (the block layer's region, whose memory the node
    /// counts). Refused when the mapping is shorter than the layout.
    pub(crate) fn over(mapping: M, layout: SlotLayout) -> io::Result<Self> {
        Ok(Self(Arc::new(Slots::over(mapping, layout)?)))
    }

    /// Hold `slot` while it holds `record`. `None` when it is being written, or holds something else by now.
    pub(crate) fn hold(&self, slot: u16, record: Record) -> Option<SlotHeld<M>> {
        let hold = self.0.hold(slot)?;
        hold.fetch_update(Ordering::AcqRel, Ordering::Relaxed, |held| (held < WRITING - 1).then_some(held + 1)).ok()?;
        // from here the hold is this value's: dropped on every path out
        let held = SlotHeld { slots: Arc::clone(&self.0), slot };
        // SAFETY: the record is inside the mapping and aligned (`Slots::record`); a reader's hold is counted in
        // the slot's word, so the writer cannot be in the slot, and the record is not being written.
        let stored = unsafe { self.0.record(slot)?.cast::<Record>().read() };
        (stored == committed(record)).then_some(held)
    }
}

/// One slot, held: its bytes where the producer wrote them. The slot is not written while this lives.
pub(crate) struct SlotHeld<M: Mapping> {
    slots: Arc<Slots<M>>,
    slot: u16,
}

impl<M: Mapping> SlotHeld<M> {
    pub(crate) fn bytes(&self) -> &[u8] {
        match self.slots.bytes(self.slot) {
            // SAFETY: the slot's entry bytes are inside the mapping (`Slots::bytes`), and this hold is counted
            // in the slot's word for as long as `self` lives, so the writer does not write them.
            Some(bytes) => unsafe { std::slice::from_raw_parts(bytes, self.slots.layout.entry_len()) },
            None => &[],
        }
    }
}

impl<M: Mapping> Drop for SlotHeld<M> {
    fn drop(&mut self) {
        if let Some(hold) = self.slots.hold(self.slot) {
            hold.fetch_sub(1, Ordering::Release);
        }
    }
}
