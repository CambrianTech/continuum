//! Shared camera previews. Two samples per second by default, independent of display rate.
//!
//! One small block per video source holds the last few reduced Y planes, written by the producer a few times a
//! second and read where they lie by anything that asks what just happened (change, motion) without touching a
//! full frame. An entry is Y only, upright and full range: the producer normalizes once, so no reader needs the
//! source's rotation or range to compare two entries. Rows are tight (stride = width).
//!
//! The block's layout is [`SlotLayout`]'s; the ring itself is `continuum-frame-block::luma`.

use std::num::{NonZeroU16, NonZeroU32};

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

/// Shared preview geometry for a camera's peripheral ring and automatic model input.
/// Resolve on the upright frame at use time, including after a track changes layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Preview {
    pub long_edge: NonZeroU16,
}

impl Default for Preview {
    fn default() -> Self {
        Self { long_edge: NonZeroU16::MIN.saturating_add(255) }
    }
}

impl Preview {
    pub fn fit(self, (w, h): (NonZeroU32, NonZeroU32)) -> (NonZeroU32, NonZeroU32) {
        let longest = u64::from(w.max(h).get());
        let edge = u64::from(self.long_edge.get());
        if longest <= edge {
            return (w, h);
        }
        let scale = |n: NonZeroU32| {
            let pixels = (u64::from(n.get()) * edge + longest / 2) / longest;
            // no larger than the edge, which is a u16
            NonZeroU32::new(pixels as u32).unwrap_or(NonZeroU32::MIN) // unwrap_or: a side that fits to less than a pixel still occupies one
        };
        (scale(w), scale(h))
    }
}

/// One camera opening's shared luminance demand. The producer never upscales a source.
/// Pixel rate prices writes, while slot count determines retained history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LumaDemand {
    pub preview: Option<Preview>,
    pub per_second: std::num::NonZeroU8,
    pub slots: NonZeroU16,
}

impl Default for LumaDemand {
    fn default() -> Self {
        Self {
            preview: Some(Preview::default()),
            per_second: std::num::NonZeroU8::MIN.saturating_add(1),
            slots: NonZeroU16::MIN.saturating_add(31),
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
        let source = (NonZeroU32::new(w)?, NonZeroU32::new(h)?);
        let (w, h) = self.preview.map_or(source, |preview| preview.fit(source));
        let dimension = |n: NonZeroU32| NonZeroU16::new(u16::try_from(n.get()).ok()?);
        Some(LumaOutput {
            geometry: LumaGeometry { width: dimension(w)?, height: dimension(h)?, slots: self.slots },
            per_second: self.per_second,
        })
    }
}

#[test]
fn actual_flow_uses_both_axes_and_the_requested_cadence() -> Result<(), &'static str> {
    use crate::Rotation::*;
    for (side, expected) in [(256, (256, 144)), (480, (480, 270)), (1920, (1920, 1080))] {
        for rate in [1, 5, 15] {
            let demand = LumaDemand {
                preview: Some(Preview { long_edge: NonZeroU16::new(side).ok_or("a side")? }),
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
                assert_eq!(demand.fit(320, 180, turn).ok_or("a small frame")?.bytes_per_second(), (if side < 320 { 256 * 144 } else { 320 * 180 }) * u64::from(rate));
            }
            assert!(demand.fit(0, 720, R0).is_none());
            assert!(demand.fit(720, 0, R90).is_none());
            assert_eq!(demand.fit(u32::MAX, 1, R180).ok_or("a narrow frame")?.geometry.height.get(), 1);
        }
    }
    Ok(())
}
