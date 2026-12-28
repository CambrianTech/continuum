//! A source's recent low-resolution luma: the layout of its ring (Joel, 2026-12-24: "Keep low res y channel
//! frames array small but available, maybe 5fps").
//!
//! One small block per video source holds the last few reduced Y planes, written by the producer a few times a
//! second and read where they lie by anything that asks what just happened (change, motion) without touching a
//! full frame. An entry is Y only, upright and full range: the producer normalizes once, so no reader needs the
//! source's rotation or range to compare two entries. Rows are tight (stride = width).
//!
//! The block's layout is [`SlotLayout`]'s; the ring itself is `continuum-frame-block::luma`.

use std::num::NonZeroU16;

use crate::{CaptureSeq, CaptureTime, SlotLayout, SlotsError};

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

/// Where everything in a luma ring's block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaLayout {
    geometry: LumaGeometry,
    slots: SlotLayout,
}

impl LumaLayout {
    /// The layout of a ring of `geometry` on a host whose pages are `page` bytes. An entry is width x height, tight rows.
    pub fn new(geometry: LumaGeometry, page: usize) -> Result<Self, SlotsError> {
        let entry_len = usize::from(geometry.width.get()).saturating_mul(usize::from(geometry.height.get())); // a saturated length is refused as too large
        Ok(Self { geometry, slots: SlotLayout::new(geometry.slots, entry_len, page)? })
    }

    pub fn geometry(&self) -> LumaGeometry {
        self.geometry
    }

    pub fn slots(&self) -> &SlotLayout {
        &self.slots
    }
}
