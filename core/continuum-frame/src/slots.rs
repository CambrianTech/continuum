//! The layout of a ring of equal slots in one block shared by two processes: control records first, then the slots' bytes
//! from a page boundary on, so a reader's device may view the bytes alone. What an entry is belongs to the ring that keeps
//! it ([`LumaLayout`](crate::LumaLayout), [`VoiceLayout`](crate::VoiceLayout)); the ring itself is
//! `continuum-frame-block`'s.

use std::num::NonZeroU16;

/// The bytes of one slot's control record: its hold word, then the entry it holds. A cache line each, so one
/// slot's hold never shares a line with another's.
pub const SLOT_CONTROL: usize = 64;
/// A slot's bytes start on this boundary: whole vectors for any kernel, any element type binds at a slot, and one
/// entry's end never shares a cache line with the next entry's start.
pub const SLOT_ALIGN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SlotsError {
    #[error("a ring of {slots} slots of {entry_len} bytes is longer than this address space")]
    TooLarge { slots: NonZeroU16, entry_len: usize },
    #[error("a page of {0} bytes cannot hold a control word in place")]
    Page(usize),
}

/// Where everything in a ring's block is. Offsets are from the block's first byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotLayout {
    slots: NonZeroU16,
    entry_len: usize,
    /// Where the slots' bytes start: the control records, rounded up to whole pages.
    bytes: usize,
    /// One slot's bytes, rounded up to [`SLOT_ALIGN`].
    slot_len: usize,
    /// The whole block, whole pages.
    len: usize,
}

impl SlotLayout {
    /// `slots` entries of at most `entry_len` bytes, on a host whose pages are `page` bytes.
    pub fn new(slots: NonZeroU16, entry_len: usize, page: usize) -> Result<Self, SlotsError> {
        if page == 0 || page % SLOT_CONTROL != 0 {
            return Err(SlotsError::Page(page));
        }
        let too_large = SlotsError::TooLarge { slots, entry_len };
        let count = usize::from(slots.get());
        let bytes = count.checked_mul(SLOT_CONTROL).and_then(|control| control.checked_next_multiple_of(page)).ok_or(too_large)?;
        let slot_len = entry_len.checked_next_multiple_of(SLOT_ALIGN).ok_or(too_large)?;
        let len = slot_len
            .checked_mul(count)
            .and_then(|all| all.checked_add(bytes))
            .and_then(|all| all.checked_next_multiple_of(page))
            .ok_or(too_large)?;
        Ok(Self { slots, entry_len, bytes, slot_len, len })
    }

    pub fn slots(&self) -> NonZeroU16 {
        self.slots
    }

    /// The whole block's length: whole pages.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Where the slots' bytes start: a page boundary, with only control records before it.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The most bytes one entry has.
    pub fn entry_len(&self) -> usize {
        self.entry_len
    }

    /// Where `slot`'s control record starts, or `None` for a slot the ring does not have.
    pub fn control(&self, slot: u16) -> Option<usize> {
        (slot < self.slots.get()).then(|| usize::from(slot) * SLOT_CONTROL)
    }

    /// Where `slot`'s bytes start, or `None` for a slot the ring does not have.
    pub fn slot(&self, slot: u16) -> Option<usize> {
        (slot < self.slots.get()).then(|| self.bytes + usize::from(slot) * self.slot_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a slot's bytes overlapping its neighbour's, the control records, or the block's end,
    // and bytes that do not start on a page (a device views whole pages). Checked on both page sizes we run
    // (4 KiB Intel, 16 KiB Apple silicon) for a tight size and one that needs the slot rounding.
    #[test]
    fn every_slot_is_its_own_aligned_range_after_the_control_pages() {
        for page in [4096usize, 16384] {
            for (entry_len, slots) in [(80 * 45, 32u16), (81 * 45, 3), (1, 600)] {
                let slots = NonZeroU16::new(slots).unwrap();
                let layout = SlotLayout::new(slots, entry_len, page).unwrap();
                assert_eq!((layout.bytes() % page, layout.len() % page), (0, 0));
                assert!(layout.control(slots.get() - 1).unwrap() + SLOT_CONTROL <= layout.bytes());
                let mut end = layout.bytes();
                for slot in 0..slots.get() {
                    let start = layout.slot(slot).unwrap();
                    assert!(start >= end, "slot {slot} starts inside the one before it");
                    assert_eq!(start % SLOT_ALIGN, 0);
                    end = start + layout.entry_len();
                }
                assert!(end <= layout.len());
                assert_eq!((layout.control(slots.get()), layout.slot(slots.get())), (None, None));
            }
        }
        let slots = NonZeroU16::new(2).unwrap();
        assert_eq!(SlotLayout::new(slots, 8, 0), Err(SlotsError::Page(0)));
        assert_eq!(SlotLayout::new(slots, usize::MAX, 4096), Err(SlotsError::TooLarge { slots, entry_len: usize::MAX }));
    }
}
