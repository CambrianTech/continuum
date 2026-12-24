//! What the fit knows of a frame beyond the contract's descriptor: where each plane's rows lie in the frame's
//! region, which samples of each plane the part to fit covers, and how a turned surface is walked.
//!
//! A [`Rotation`] is how the stored surface must be turned to be upright, clockwise: at `R90` the stored left
//! edge is the upright top. A part is fractions of the upright surface. Neither moves a byte, and no kernel
//! walks backwards: the part is found where the turn stores it ([`Framed::covered`]), a quarter turn swaps
//! which stored axis each pass runs along ([`Reads::walk`]), and an axis the turn reverses has its taps
//! reversed once, when the fitting is made ([`upright`]).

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

    /// The stored pixels the part covers. Each edge is taken at its nearest pixel boundary of the upright
    /// surface, never less than one pixel, so a part made from pixel counts over the upright size is exactly
    /// those pixels; they are then found where the turn stores them.
    pub(super) fn covered(&self) -> Covered {
        let edges = self.part.edges();
        // an edge is 0 to 1 (`Region::new`), so each product is 0 to the extent
        let at = |edge: f32, extent: NonZeroU32| (f64::from(edge) * f64::from(extent.get())).round() as u32;
        let span = |low: f32, high: f32, extent: NonZeroU32| {
            let from = at(low, extent).min(extent.get() - 1);
            let until = at(high, extent).max(from + 1);
            (from, NonZeroU32::MIN.saturating_add(until - from - 1))
        };
        let (stored_wide, stored_tall) = self.size;
        let (wide, tall) = match self.rotation {
            Rotation::R0 | Rotation::R180 => (stored_wide, stored_tall),
            Rotation::R90 | Rotation::R270 => (stored_tall, stored_wide),
        };
        let ((left, width), (top, height)) = (span(edges.left, edges.right, wide), span(edges.top, edges.bottom, tall));
        // a span ends inside its extent, so what lies past it is not negative
        let past = |extent: NonZeroU32, from: u32, length: NonZeroU32| extent.get() - from - length.get();
        match self.rotation {
            Rotation::R0 => Covered { left, top, width, height },
            Rotation::R90 => Covered { left: top, top: past(stored_tall, left, width), width: height, height: width },
            Rotation::R180 => Covered { left: past(stored_wide, left, width), top: past(stored_tall, top, height), width, height },
            Rotation::R270 => Covered { left: past(stored_wide, top, height), top: left, width: height, height: width },
        }
    }
}

/// The part of one plane a kernel reads, in the plane's own samples as stored, and the turn it is read by.
pub(super) struct Reads {
    pub plane: Plane,
    pub turn: Rotation,
    pub left: u32,
    pub top: u32,
    /// Bytes per pixel, and where red, green and blue are in one.
    pub pixel: u32,
    pub order: [u32; 3],
    pub samples: NonZeroU32,
    pub rows: NonZeroU32,
}

/// How a kernel walks a plane's part: the byte of its first stored sample, the bytes from one sample to the
/// next along the axis the across pass resamples and from one of its rows to the next, and how many such rows
/// there are. Unturned or upside down the pass runs along the stored rows; a quarter turn runs it down the
/// stored columns. It always walks forwards through the bytes, so a turned surface costs what an upright one does.
pub(super) struct Walk {
    pub origin: u32,
    pub along: u32,
    pub next: u32,
    pub rows: NonZeroU32,
}

impl Reads {
    pub(super) fn walk(&self) -> Result<Walk, FitRefused> {
        let (pixel, stride) = (self.pixel, self.plane.stride.get());
        let origin = u64::from(self.plane.offset) + u64::from(self.top) * u64::from(stride) + u64::from(self.left) * u64::from(pixel);
        let origin = u32::try_from(origin).map_err(|_| FitRefused::TooLarge)?;
        Ok(match self.turn {
            Rotation::R0 | Rotation::R180 => Walk { origin, along: pixel, next: stride, rows: self.rows },
            Rotation::R90 | Rotation::R270 => Walk { origin, along: stride, next: pixel, rows: self.samples },
        })
    }

    /// The bytes of the frame's region it reads up to: its last row ends where its part does, not at the stride.
    pub(super) fn until(&self) -> u64 {
        let last_row = u64::from(self.top) + u64::from(self.rows.get()) - 1;
        let row_end = (u64::from(self.left) + u64::from(self.samples.get())) * u64::from(self.pixel);
        u64::from(self.plane.offset) + last_row * u64::from(self.plane.stride.get()) + row_end
    }
}

/// One axis of a plane as a pass reads it: the part among its samples as the upright picture sees them, and
/// whether its bytes lie in the other order (so its taps are made for the picture, then reversed).
#[derive(Clone, Copy)]
pub(crate) struct Reading {
    pub lattice: Lattice,
    pub backwards: bool,
}

/// A plane's stored axes as the two passes read them: the axis the across pass resamples, then the one the down
/// pass does. A quarter turn swaps them, and an axis the turn reverses is seen flipped and read backwards.
pub(crate) fn upright(turn: Rotation, across: Lattice, down: Lattice) -> (Reading, Reading) {
    let (as_stored, reversed) = (|lattice| Reading { lattice, backwards: false }, |lattice: Lattice| Reading { lattice: lattice.flipped(), backwards: true });
    match turn {
        Rotation::R0 => (as_stored(across), as_stored(down)),
        Rotation::R90 => (reversed(down), as_stored(across)),
        Rotation::R180 => (reversed(across), reversed(down)),
        Rotation::R270 => (as_stored(down), reversed(across)),
    }
}

/// A part of a frame in its stored pixels, from the stored top left.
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

/// Where a chroma sample sits off the centre of its cell, across and down the stored surface, in chroma samples. A cell is two
/// luma samples wide: one sited on the left luma column sits a quarter of a cell left of its centre.
pub(super) fn sited(siting: Siting) -> (f64, f64) {
    match siting {
        Siting::Center => (0.0, 0.0),
        Siting::Left => (-0.25, 0.0),
        Siting::TopLeft => (-0.25, -0.25),
    }
}
