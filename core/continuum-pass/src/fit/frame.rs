//! What the fit knows of a frame beyond the contract's descriptor: where each plane's rows lie in the frame's
//! region, and which samples of each plane the part to fit covers.

use std::num::NonZeroU32;

use continuum_frame::{Pixels, Rotation, Siting, SurfaceDesc, Yuv};

use super::FitRefused;
use crate::resample::Lattice;

/// Where one plane's rows lie in the frame's region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plane {
    /// Bytes from the region's start to the plane's first row.
    pub offset: u32,
    /// Bytes from one row's start to the next.
    pub stride: NonZeroU32,
}

/// A frame's samples as the kernels read them: the contract's [`Pixels`] joined with where its planes lie, so a
/// layout and a plane count that disagree cannot be held.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Layout {
    /// One plane of `pixel`-byte pixels, with red, green and blue at `order` in each.
    Packed { plane: Plane, order: [u32; 3], pixel: u32 },
    /// Luma at full size and chroma at half: U and V interleaved in one plane (`v` is `None`), or a plane each.
    Planar { luma: Plane, u: Plane, v: Option<Plane>, yuv: Yuv },
}

/// How a frame's bytes are laid out, and which part of it to fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framed {
    /// The surface's width and height, in pixels, as stored.
    pub size: (NonZeroU32, NonZeroU32),
    pub rotation: Rotation,
    /// The part to fit. [`continuum_frame::Region::WHOLE`] is the frame.
    pub part: continuum_frame::Region,
    pub(super) layout: Layout,
}

impl Framed {
    /// `part` of a surface whose planes lie at `planes` in its region, in the layout's own order.
    pub fn of(surface: &SurfaceDesc, planes: &[Plane], part: continuum_frame::Region) -> Result<Self, FitRefused> {
        let pixels = surface.pixels;
        let layout = match (pixels, planes) {
            (Pixels::Rgba8, [plane]) => Layout::Packed { plane: *plane, order: [0, 1, 2], pixel: 4 },
            (Pixels::Bgra8, [plane]) => Layout::Packed { plane: *plane, order: [2, 1, 0], pixel: 4 },
            (Pixels::Nv12(yuv), [luma, chroma]) => Layout::Planar { luma: *luma, u: *chroma, v: None, yuv },
            (Pixels::I420(yuv), [luma, u, v]) => Layout::Planar { luma: *luma, u: *u, v: Some(*v), yuv },
            _ => return Err(FitRefused::Planes { pixels, given: planes.len() }),
        };
        Ok(Self { size: surface.size, rotation: surface.rotation, part, layout })
    }

    /// The pixels the part covers: each edge at its nearest pixel boundary, and never less than one pixel. A
    /// part made from pixel counts over the frame's size comes back as exactly those pixels.
    pub(super) fn covered(&self) -> Covered {
        let edges = self.part.edges();
        // an edge is 0 to 1 (`Region::new`), so each product is 0 to the extent
        let at = |edge: f32, extent: NonZeroU32| (f64::from(edge) * f64::from(extent.get())).round() as u32;
        let span = |low: f32, high: f32, extent: NonZeroU32| {
            let from = at(low, extent).min(extent.get() - 1);
            let until = at(high, extent).max(from + 1);
            (from, NonZeroU32::MIN.saturating_add(until - from - 1))
        };
        let ((left, width), (top, height)) = (span(edges.left, edges.right, self.size.0), span(edges.top, edges.bottom, self.size.1));
        Covered { left, top, width, height }
    }
}

/// A part of a frame in its own pixels, from its top left.
pub(super) struct Covered {
    pub left: u32,
    pub top: u32,
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

/// The half-size samples that cover `length` full-size ones from `from` along one axis: the first of them, and
/// the part among them. `shift` is where a half-size sample sits off its cell's centre.
pub(super) fn halved(from: u32, length: NonZeroU32, shift: f64) -> (u32, Lattice) {
    let (first, last) = (from / 2, (from + (length.get() - 1)) / 2);
    let lattice = Lattice { samples: NonZeroU32::MIN.saturating_add(last - first), start: f64::from(from) / 2.0 - f64::from(first), length: f64::from(length.get()) / 2.0, shift };
    (first, lattice)
}

/// Where a chroma sample sits off the centre of its cell, across and down, in chroma samples. A cell is two
/// luma samples wide: one sited on the left luma column sits a quarter of a cell left of its centre.
pub(super) fn sited(siting: Siting) -> (f64, f64) {
    match siting {
        Siting::Center => (0.0, 0.0),
        Siting::Left => (-0.25, 0.0),
        Siting::TopLeft => (-0.25, -0.25),
    }
}
