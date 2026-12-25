//! What a video frame's native surface is (docs/architecture/NATIVE-FRAME-TRANSPORT.md).
//!
//! A frame is a block whose source form is the producer's own surface: device textures, never encoded, never copied
//! to cross a boundary. This crate holds only what every producer and consumer must agree on to read one:
//!
//! - [`SurfaceDesc`]: which frame it is, how big, how rotated, on which device, and how its pixels are laid out.
//! - [`Yuv`]: the colour facts of a YUV surface, each with its source ([`Stated`]); never a silent default.
//! - [`Yuv::to_rgb`]: the one matrix a fit pass applies. The Metal shader and the CUDA kernel take its output.
//! - [`Region`]: a part of a surface in normalized coordinates. A crop is a parameter of a fit, not a new surface.
//! - [`HostFrame`]: what crosses from a producer process for a frame held in host memory: the description, when
//!   it arrived, and its planes as checked spans of one shared block ([`HostPlanes`]). No pixel, no text.
//! - [`LumaLayout`]: where a source's ring of recent low-resolution luma keeps each entry in its one small block.
//!
//! Not here: the surface's lifetime (its block's lease), completion of a read (per use, the lease's), the fitted
//! size (the model's), and any pixel.
#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod colour;
mod luma;
mod planes;
mod region;
mod surface;

pub use colour::{Matrix, Range, Siting, Stated, ToRgb, Yuv};
pub use luma::{LumaEntry, LumaError, LumaGeometry, LumaLayout, SLOT_ALIGN, SLOT_CONTROL};
pub use planes::{ArrivalTime, HostFrame, HostPlanes, PlaneShape, PlaneSpan, PlanesError};
pub use region::{Edges, PixelCrop, Region, RegionError};
pub use surface::{CaptureSeq, CaptureTime, Device, FrameId, Generation, Pixels, Rotation, SourceId, SurfaceDesc};
