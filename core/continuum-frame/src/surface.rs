//! Which frame a surface is, and how its pixels are laid out.

use crate::Yuv;
use std::num::NonZeroU32;

/// One publication (a camera or screen track), named once when it is bound. Never a string on the frame path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub u32);

/// The frame's order within its source. The same pixels can recur; the sequence does not.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CaptureSeq(pub u64);

/// Bumps when the source's surfaces stop being comparable: a re-open, a new size, layout or colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Generation(pub u32);

/// When the frame was captured, in microseconds on the producer's clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CaptureTime(pub u64);

/// The device a surface's textures live on, as the backend numbers its devices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Device(pub u32);

/// A frame's identity. Never a hash of its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameId {
    pub source: SourceId,
    pub generation: Generation,
    pub seq: CaptureSeq,
}

/// How the producer says the surface must be turned to be upright: CLOCKWISE by this much, as WebRTC's
/// `VideoRotation` (R90: the stored left edge is the upright top). Applied in the fit pass, never by a copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rotation {
    R0,
    R90,
    R180,
    R270,
}

/// The surface's planes. Colour facts exist only where they apply.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pixels {
    /// One plane, 8 bits per channel, red first.
    Rgba8,
    /// One plane, 8 bits per channel, blue first.
    Bgra8,
    /// Two planes: luma, then interleaved chroma at half size.
    Nv12(Yuv),
    /// Three planes: luma, then each chroma at half size.
    I420(Yuv),
}

impl Pixels {
    /// How many textures the surface has.
    pub fn planes(self) -> usize {
        match self {
            Pixels::Rgba8 | Pixels::Bgra8 => 1,
            Pixels::Nv12(_) => 2,
            Pixels::I420(_) => 3,
        }
    }

    /// The colour facts, where the layout has them.
    pub fn yuv(self) -> Option<Yuv> {
        match self {
            Pixels::Rgba8 | Pixels::Bgra8 => None,
            Pixels::Nv12(yuv) | Pixels::I420(yuv) => Some(yuv),
        }
    }
}

/// One frame's surface as its producer made it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceDesc {
    pub id: FrameId,
    pub captured_at: CaptureTime,
    /// Width and height of the luma (or only) plane, in pixels, before rotation.
    pub size: (NonZeroU32, NonZeroU32),
    pub rotation: Rotation,
    pub device: Device,
    pub pixels: Pixels,
}

impl SurfaceDesc {
    /// Width and height as a mind sees it: after rotation.
    pub fn upright_size(&self) -> (NonZeroU32, NonZeroU32) {
        match self.rotation {
            Rotation::R0 | Rotation::R180 => self.size,
            Rotation::R90 | Rotation::R270 => (self.size.1, self.size.0),
        }
    }
}
