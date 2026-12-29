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

/// The ring's shape: the most an entry takes and how many the block holds. Stated once, when the ring is announced. An
/// entry says its own size: a source that lowers its resolution mid-call writes smaller ones, never upscaled.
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

impl LumaGeometry {
    /// Whether an entry of `size` fits a slot. Rows are tight, so its bytes decide.
    pub fn holds(&self, (width, height): (NonZeroU16, NonZeroU16)) -> bool {
        u32::from(width.get()) * u32::from(height.get()) <= u32::from(self.width.get()) * u32::from(self.height.get())
    }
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

/// One camera opening's shared luminance demand. None keeps native resolution.
/// Pixel rate prices writes, while slot count determines retained history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaDemand {
    pub short_side: Option<NonZeroU16>,
    pub per_second: std::num::NonZeroU8,
    pub slots: NonZeroU16,
}

impl Default for LumaDemand {
    fn default() -> Self {
        Self {
            short_side: NonZeroU16::new(480),
            per_second: std::num::NonZeroU8::MIN.saturating_add(4), // five a second
            slots: NonZeroU16::MIN.saturating_add(31), // thirty-two entries
        }
    }
}

/// Actual full-field output after source limits and rotation. Readers share it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaOutput {
    pub geometry: LumaGeometry,
    pub per_second: std::num::NonZeroU8,
}

impl LumaOutput {
    /// Y8 payload only. The ring layout separately accounts for pages and headers.
    pub fn bytes_per_second(self) -> u64 {
        u64::from(self.geometry.width.get()) * u64::from(self.geometry.height.get()) * u64::from(self.per_second.get())
    }
}

impl LumaDemand {
    /// Round once, retaining the whole field. Empty or unrepresentable sources have no output.
    pub fn fit(self, width: u32, height: u32, rotation: crate::Rotation) -> Option<LumaOutput> {
        use crate::Rotation::*;
        let (w, h) = match rotation {
            R0 | R180 => (width, height),
            R90 | R270 => (height, width),
        };
        let short = u64::from(std::num::NonZeroU32::new(w.min(h))?.get());
        let extent = self.short_side.map_or(short, |n| short.min(u64::from(n.get())));
        let dimension = |n: u32| NonZeroU16::new(u16::try_from((u64::from(n) * extent + short / 2) / short).ok()?);
        Some(LumaOutput {
            geometry: LumaGeometry { width: dimension(w)?, height: dimension(h)?, slots: self.slots },
            per_second: self.per_second,
        })
    }
}

#[test]
fn actual_flow_uses_both_axes_and_the_requested_cadence() -> Result<(), &'static str> {
    use crate::Rotation::*;
    for (side, expected) in [(Some(256), (455, 256)), (Some(480), (853, 480)), (None, (1920, 1080))] {
        for rate in [1, 5, 15] {
            let demand = LumaDemand {
                short_side: side.and_then(NonZeroU16::new),
                per_second: std::num::NonZeroU8::new(rate).ok_or("a rate")?,
                slots: NonZeroU16::new(7).ok_or("a depth")?,
            };
            for turn in [R0, R90, R180, R270] {
                let offered = demand.fit(1920, 1080, turn).ok_or("a whole frame")?;
                let g = offered.geometry;
                let dims = if matches!(turn, R90 | R270) { (expected.1, expected.0) } else { expected };
                assert_eq!((g.width.get(), g.height.get()), dims);
                assert_eq!(g.slots.get(), 7);
                assert_eq!(offered.bytes_per_second(), u64::from(dims.0) * u64::from(dims.1) * u64::from(rate));
                assert_eq!(demand.fit(320, 180, turn).ok_or("a small frame")?.bytes_per_second(), 320 * 180 * u64::from(rate));
            }
            assert!(demand.fit(0, 720, R0).is_none());
            assert!(demand.fit(720, 0, R90).is_none());
            assert!(demand.fit(u32::MAX, 1, R180).is_none());
        }
    }
    Ok(())
}
