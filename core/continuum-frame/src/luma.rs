//! A source's recent low-resolution luma: the layout of its ring (Joel, 2026-12-24: "Keep low res y channel
//! frames array small but available, maybe 5fps").
//!
//! One small block per video source holds the last few reduced Y planes, written by the producer a few times a
//! second and read where they lie by anything that asks what just happened (change, motion) without touching a
//! full frame. An entry is Y only, upright and full range: the producer normalizes once, so no reader needs the
//! source's rotation or range to compare two entries. Rows are tight (stride = width).
//!
//! The block is control words first, then pixels from a page boundary on, so a reader's device may view the
//! pixels alone. This file is the arithmetic both sides share; the ring itself is `continuum-frame-block::luma`.

use std::num::NonZeroU16;

use crate::{CaptureSeq, CaptureTime};

/// The ring's shape: every entry's size and how many the block holds. Stated once, when the ring is announced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LumaGeometry {
    pub width: NonZeroU16,
    pub height: NonZeroU16,
    pub slots: NonZeroU16,
}

/// One entry: which capture it reduces, when that was, and whether the full frame of the same capture was sent
/// too (most are not: the ring runs faster than full frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LumaEntry {
    pub seq: CaptureSeq,
    pub captured_at: CaptureTime,
    pub full_frame: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LumaError {
    #[error("a luma ring of {0:?} is longer than this address space")]
    TooLarge(LumaGeometry),
    #[error("a page of {0} bytes cannot hold a control word in place")]
    Page(usize),
}

/// The bytes of one slot's control record: its hold word, then the entry it holds. A cache line each, so one
/// slot's hold never shares a line with another's.
pub const SLOT_CONTROL: usize = 64;
/// Pixels of a slot start on this boundary: whole vectors for any kernel, any element type binds at a slot, and
/// one entry's last row never shares a cache line with the next entry's first.
pub const SLOT_ALIGN: usize = 64;

/// Where everything in a ring's block is. Offsets are from the block's first byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaLayout {
    geometry: LumaGeometry,
    /// Where pixels start: the control records, rounded up to whole pages.
    pixels: usize,
    /// One slot's pixels, rounded up to [`SLOT_ALIGN`].
    slot_len: usize,
    /// The whole block, whole pages.
    len: usize,
}

impl LumaLayout {
    /// The layout of a ring of `geometry` on a host whose pages are `page` bytes.
    pub fn new(geometry: LumaGeometry, page: usize) -> Result<Self, LumaError> {
        if page == 0 || page % SLOT_CONTROL != 0 {
            return Err(LumaError::Page(page));
        }
        let too_large = LumaError::TooLarge(geometry);
        let slots = usize::from(geometry.slots.get());
        let pixels = slots.checked_mul(SLOT_CONTROL).and_then(|control| control.checked_next_multiple_of(page)).ok_or(too_large)?;
        let slot_len = usize::from(geometry.width.get())
            .checked_mul(usize::from(geometry.height.get()))
            .and_then(|bytes| bytes.checked_next_multiple_of(SLOT_ALIGN))
            .ok_or(too_large)?;
        let len = slot_len
            .checked_mul(slots)
            .and_then(|bytes| bytes.checked_add(pixels))
            .and_then(|bytes| bytes.checked_next_multiple_of(page))
            .ok_or(too_large)?;
        Ok(Self { geometry, pixels, slot_len, len })
    }

    pub fn geometry(&self) -> LumaGeometry {
        self.geometry
    }

    /// The whole block's length: whole pages.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Where the pixels start: a page boundary, with only control records before it.
    pub fn pixels(&self) -> usize {
        self.pixels
    }

    /// The bytes of one entry's Y plane: width x height, tight rows.
    pub fn entry_len(&self) -> usize {
        usize::from(self.geometry.width.get()) * usize::from(self.geometry.height.get()) // inside slot_len, which new() computed checked
    }

    /// Where `slot`'s control record starts, or `None` for a slot the ring does not have.
    pub fn control(&self, slot: u16) -> Option<usize> {
        (slot < self.geometry.slots.get()).then(|| usize::from(slot) * SLOT_CONTROL)
    }

    /// Where `slot`'s pixels start, or `None` for a slot the ring does not have.
    pub fn slot(&self, slot: u16) -> Option<usize> {
        (slot < self.geometry.slots.get()).then(|| self.pixels + usize::from(slot) * self.slot_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(width: u16, height: u16, slots: u16) -> LumaGeometry {
        LumaGeometry {
            width: NonZeroU16::new(width).unwrap(),
            height: NonZeroU16::new(height).unwrap(),
            slots: NonZeroU16::new(slots).unwrap(),
        }
    }

    // what this catches: a slot's pixels overlapping its neighbour's, the control records, or the block's end,
    // and pixels that do not start on a page (a device views whole pages). Checked on both page sizes we run
    // (4 KiB Intel, 16 KiB Apple silicon) for a tight size and one that needs the slot rounding.
    #[test]
    fn every_slot_is_its_own_aligned_range_after_the_control_pages() {
        for page in [4096usize, 16384] {
            for shape in [geometry(80, 45, 32), geometry(81, 45, 3), geometry(1, 1, 600)] {
                let layout = LumaLayout::new(shape, page).unwrap();
                let slots = shape.slots.get();
                assert_eq!(layout.pixels() % page, 0);
                assert_eq!(layout.len() % page, 0);
                assert!(layout.control(slots - 1).unwrap() + SLOT_CONTROL <= layout.pixels());
                let mut end = layout.pixels();
                for slot in 0..slots {
                    let start = layout.slot(slot).unwrap();
                    assert!(start >= end, "slot {slot} starts inside the one before it");
                    assert_eq!(start % SLOT_ALIGN, 0);
                    end = start + layout.entry_len();
                }
                assert!(end <= layout.len());
                assert_eq!((layout.control(slots), layout.slot(slots)), (None, None));
            }
        }
        assert_eq!(LumaLayout::new(geometry(80, 45, 32), 0), Err(LumaError::Page(0)));
    }
}
