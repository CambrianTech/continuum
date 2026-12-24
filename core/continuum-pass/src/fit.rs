//! [`Fit`]: a frame made ready for a vision projector, where the frame lies.
//!
//! A projector reads float samples at a size it chooses, resampled and normalized the way its reference image
//! processor does. Made on the CPU that is a decode, a resize and a normalize per frame; here it is two kernels
//! in one submission over the frame's own bytes: resample across, then resample down and normalize. A part of
//! the frame ([`continuum_frame::Region`]) is an offset into it and costs nothing.
//!
//! What a frame is comes from `continuum-frame`, the contract every producer and consumer shares: its
//! [`Pixels`], its [`Rotation`] and the part of it to fit. This fit reads the one-plane layouts as they lie; a
//! layout it has no kernel for yet is refused by name ([`FitRefused::Layout`]), never read as another.
//!
//! The result is the engine's own, bit for bit: Pillow's two fixed-point passes ([`crate::resample`]), then
//! `(sample / 255 - mean) / std` read from a table of the 256 values a sample can take, in the engine's layout
//! (rows of interleaved red, green, blue floats).
//!
//! - [`Fit`]: the two kernels compiled for a device, once.
//! - [`Fitting`]: one frame layout fitted to one target: its tables and its working rows, made once and reused
//!   for every frame of that layout.

use std::num::NonZeroU32;

use bytemuck::{Pod, Zeroable};
use continuum_blocks::{Region, RegionRefusal, Regions};
use continuum_frame::{Pixels, Rotation, SurfaceDesc};

use crate::resample::{Axis, Filter, Taps};
use crate::{Access, Device, Grid, Kernel, On, Pass, Ran, Refused, Scope, Slot};

#[cfg(any(test, feature = "test-fixtures"))]
pub mod proof; // the frames, shapes and engine results every device is checked against

/// Where red, green and blue lie in a pixel of a one-plane layout, and how many bytes a pixel is. `None` for a
/// layout whose colour is spread over planes.
pub(crate) fn plane(pixels: Pixels) -> Option<([u32; 3], u32)> {
    match pixels {
        Pixels::Rgba8 => Some(([0, 1, 2], 4)),
        Pixels::Bgra8 => Some(([2, 1, 0], 4)),
        Pixels::Nv12(_) | Pixels::I420(_) => None,
    }
}

/// How a frame's bytes are laid out, and which part of it to fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framed {
    /// The surface's width and height, in pixels, as stored.
    pub size: (NonZeroU32, NonZeroU32),
    /// Bytes from one row's start to the next.
    pub stride: NonZeroU32,
    pub pixels: Pixels,
    pub rotation: Rotation,
    /// The part to fit. [`continuum_frame::Region::WHOLE`] is the frame.
    pub part: continuum_frame::Region,
}

impl Framed {
    /// `part` of a surface whose rows lie `stride` bytes apart.
    pub fn of(surface: &SurfaceDesc, stride: NonZeroU32, part: continuum_frame::Region) -> Self {
        Self { size: surface.size, stride, pixels: surface.pixels, rotation: surface.rotation, part }
    }

    /// The pixels the part covers: each edge at its nearest pixel boundary, and never less than one pixel. A
    /// part made from pixel counts over the frame's size comes back as exactly those pixels.
    fn covered(&self) -> Covered {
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
struct Covered {
    left: u32,
    top: u32,
    width: NonZeroU32,
    height: NonZeroU32,
}

/// A projector's normalization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Norm {
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

/// What a projector reads: its size, and how its reference processor resamples and normalizes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
    pub filter: Filter,
    pub norm: Norm,
}

/// Both kernels' parameters: where things are, in the units each kernel indexes by. Offsets into the tables
/// count 32-bit words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct FitParams {
    pub stride: u32,
    pub left: u32,
    pub top: u32,
    pub pixel: u32,
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    /// The fitted width, and the working rows' width.
    pub wide: u32,
    /// The cropped height: how many working rows there are.
    pub rows: u32,
    /// The fitted height.
    pub tall: u32,
    pub across_reach: u32,
    pub across_spans: u32,
    pub across_weights: u32,
    pub down_reach: u32,
    pub down_spans: u32,
    pub down_weights: u32,
    /// The 3 x 256 normalized values a sample can take, as float bits.
    pub shades: u32,
    pub unused: u32,
}

/// Resample the cropped frame across: `rows` working rows of `wide` four-byte pixels.
pub struct Across;

impl Kernel for Across {
    const NAME: &'static str = "fit_across";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // frame, tables, working rows
    type Params = FitParams;
}

/// Resample the working rows down and normalize: `tall` rows of `wide` pixels of three floats.
pub struct Down;

impl Kernel for Down {
    const NAME: &'static str = "fit_down";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // working rows, tables, fitted
    type Params = FitParams;
}

/// Why a frame was not fitted.
#[derive(Debug, thiserror::Error)]
pub enum FitRefused {
    #[error("no region for the fitting: {0}")]
    Region(#[from] RegionRefusal),
    #[error(transparent)]
    Pass(#[from] Refused),
    #[error("the frame holds {holds} bytes and this layout reads {reads}")]
    FrameShort { holds: usize, reads: usize },
    #[error("the fitted region holds {holds} bytes and the fit writes {writes}")]
    FittedShort { holds: usize, writes: usize },
    #[error("a fitting this large is not addressable")]
    TooLarge,
    #[error("no fit kernel reads a {pixels:?} surface turned {rotation:?} yet")]
    Layout { pixels: Pixels, rotation: Rotation },
}

/// One frame layout fitted to one target: made once, reused for every frame of that layout.
pub struct Fitting {
    params: FitParams,
    tables: Region,
    working: Region,
    reads: usize,
    writes: usize,
}

impl Fitting {
    pub fn new(regions: &dyn Regions, framed: Framed, target: Target) -> Result<Self, FitRefused> {
        let (Some(([red, green, blue], pixel)), Rotation::R0) = (plane(framed.pixels), framed.rotation) else {
            return Err(FitRefused::Layout { pixels: framed.pixels, rotation: framed.rotation });
        };
        let part = framed.covered();
        let across = Taps::new(Axis { from: part.width, to: target.width }, target.filter);
        let down = Taps::new(Axis { from: part.height, to: target.height }, target.filter);
        // the tables, in words: each axis's spans then its weights, then the shades
        let shades = (0..3usize).flat_map(|channel| {
            let (mean, std) = (target.norm.mean[channel], target.norm.std[channel]);
            // the engine's own two steps, in its order, so each of the 256 values is its float exactly
            (0..=255u8).map(move |sample| ((f32::from(sample) / 255.0 - mean) / std).to_bits() as i32)
        });
        let words: Vec<i32> = [&across, &down]
            .into_iter()
            .flat_map(|taps| taps.spans.iter().flatten().chain(&taps.weights).copied())
            .chain(shades)
            .collect();
        let at = |words_before: usize| u32::try_from(words_before).map_err(|_| FitRefused::TooLarge);
        let across_weights = across.spans.len() * 2;
        let down_spans = across_weights + across.weights.len();
        let down_weights = down_spans + down.spans.len() * 2;
        let (wide, rows, tall) = (target.width.get(), part.height.get(), target.height.get());
        let params = FitParams {
            stride: framed.stride.get(),
            left: part.left,
            top: part.top,
            pixel,
            red,
            green,
            blue,
            wide,
            rows,
            tall,
            across_reach: across.reach,
            across_spans: 0,
            across_weights: at(across_weights)?,
            down_reach: down.reach,
            down_spans: at(down_spans)?,
            down_weights: at(down_weights)?,
            shades: at(down_weights + down.weights.len())?,
            unused: 0,
        };
        let bytes = |cells: u64, each: u64| usize::try_from(cells * each).map_err(|_| FitRefused::TooLarge);
        let mut tables = regions.region(words.len() * 4)?;
        // made once per layout, a few kilobytes
        for (stored, word) in tables.as_mut_slice().chunks_exact_mut(4).zip(&words) {
            stored.copy_from_slice(&word.to_ne_bytes());
        }
        let working = regions.region(bytes(u64::from(wide) * u64::from(rows), 4)?)?;
        // the last row it reads ends where its part does, not at the row's stride
        let last_row = u64::from(part.top) + u64::from(rows) - 1;
        let row_end = (u64::from(part.left) + u64::from(part.width.get())) * u64::from(pixel);
        let reads = bytes(last_row * u64::from(framed.stride.get()) + row_end, 1)?;
        let writes = bytes(u64::from(wide) * u64::from(tall), 12)?;
        Ok(Self { params, tables, working, reads, writes })
    }

    /// How many bytes a fitted frame is: `height` rows of `width` pixels of three floats.
    pub fn fitted_bytes(&self) -> usize {
        self.writes
    }
}

/// The fit's two kernels, compiled for a device once.
pub struct Fit<D: Device> {
    across: Pass<Across, D>,
    down: Pass<Down, D>,
}

impl<D: Device> Fit<D>
where
    Across: On<D>,
    Down: On<D>,
{
    pub fn compile(device: &D) -> Result<Self, Refused> {
        Ok(Self { across: Pass::compile(device)?, down: Pass::compile(device)? })
    }

    /// Fit `frame` into `fitted`, both where they lie, as one submission.
    pub fn run(&self, device: &D, frame: &Region, fitting: &mut Fitting, fitted: &mut Region) -> Result<Ran, FitRefused> {
        if frame.len() < fitting.reads {
            return Err(FitRefused::FrameShort { holds: frame.len(), reads: fitting.reads });
        }
        if fitted.len() < fitting.writes {
            return Err(FitRefused::FittedShort { holds: fitted.len(), writes: fitting.writes });
        }
        let params = fitting.params;
        let scope = Scope { shared: &[frame, &fitting.tables], held: &[&mut fitting.working, fitted] };
        let (frame, tables, working, fitted) = (Slot::Shared(0), Slot::Shared(1), Slot::Held(0), Slot::Held(1));
        let (across, down) = ([frame, tables, working], [working, tables, fitted]);
        let steps = [
            self.across.step(&across, &params, Grid { width: params.wide, height: params.rows })?,
            self.down.step(&down, &params, Grid { width: params.wide, height: params.tall })?,
        ];
        Ok(device.run(&scope, &steps)?)
    }
}

#[cfg(test)]
mod tests {
    use super::proof::{fitted, Case, CASES};
    use super::*;
    use crate::Cpu;
    use continuum_blocks::fixtures::Pages;
    use continuum_blocks::TierKind;

    const PAGES: Pages = Pages(TierKind::Unified);

    fn proven<D: Device>(device: &D, case: &Case, runs: usize) -> proof::Fitted
    where
        Across: On<D>,
        Down: On<D>,
    {
        match fitted(device, &PAGES, case, runs) {
            Ok(fitted) => fitted,
            Err(unproven) => panic!("test: {}: {unproven}", case.name),
        }
    }

    // what this catches: a wrong stride, crop offset, channel order or normalization. A crop fitted to its own
    // size passes every sample through untouched, so each float is exactly its sample over 255.
    #[test]
    fn a_crop_at_its_own_size_is_its_samples() {
        for pixels in [Pixels::Rgba8, Pixels::Bgra8] {
            let plain = Norm { mean: [0.0; 3], std: [1.0; 3] };
            let case = Case { name: "its own size", frame: [64, 32], pixels, crop: [5, 9, 16, 8], to: [16, 8], filter: Filter::Bicubic, norm: plain, engine: 0 };
            let expected = (0..8u32).flat_map(|y| (0..16u32).flat_map(move |x| (0..3u32).map(move |c| (f32::from(proof::shade([x + 5, y + 9], c)) / 255.0).to_bits())));
            assert!(proven(&Cpu, &case, 1).bits.into_iter().eq(expected), "{pixels:?}: the fitted crop is not the frame's own samples");
        }
    }

    // what this catches: the fit drifting from what the engine itself would have fed the projector. A fitted
    // frame that is close but not the same is a different image to the model, with no error anywhere.
    #[test]
    fn the_reference_makes_the_engines_own_bytes() {
        for case in &CASES {
            assert_eq!(proven(&Cpu, case, 1).hash, case.engine, "{}: not the bytes the engine makes from this frame", case.name);
        }
    }

    // what this catches: a frame or a fitted region too short for the layout would be read or written past its
    // end on the device, where nothing checks.
    #[test]
    fn a_region_too_short_is_refused_before_the_device() {
        let case = &CASES[0];
        let Some((framed, target)) = case.layout() else { panic!("test: the case has a zero size") };
        let made = Fit::compile(&Cpu).map(|fit| (fit, Fitting::new(&PAGES, framed, target), PAGES.region(4), PAGES.region(4), case.frame(&PAGES)));
        let Ok((fit, Ok(mut fitting), Ok(short), Ok(mut small), Ok(source))) = made else { panic!("test: setup refused") };
        assert!(matches!(fit.run(&Cpu, &short, &mut fitting, &mut small), Err(FitRefused::FrameShort { .. })));
        assert!(matches!(fit.run(&Cpu, &source, &mut fitting, &mut small), Err(FitRefused::FittedShort { .. })));
    }

    // what this catches: a two-plane or turned surface read as upright RGBA would feed the model luma as colour
    // or a sideways image, with no error anywhere. A layout without a kernel is refused by name.
    #[test]
    fn a_layout_without_a_kernel_is_refused_by_name() {
        use continuum_frame::{Matrix, Range, Siting, Stated, Yuv};
        let Some((framed, target)) = CASES[0].layout() else { panic!("test: the case has a zero size") };
        let yuv = Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported };
        for unread in [Framed { pixels: Pixels::Nv12(yuv), ..framed }, Framed { rotation: Rotation::R90, ..framed }] {
            assert!(matches!(Fitting::new(&PAGES, unread, target), Err(FitRefused::Layout { .. })), "{unread:?} was fitted");
        }
    }

    // what this catches: a device kernel drifting from the reference by even one bit, in any of the shapes a
    // frame arrives in (shrunk, grown, cropped, either channel order, either filter).
    #[test]
    fn every_device_this_node_has_fits_every_case_to_the_references_bits() {
        for case in &CASES {
            let reference = proven(&Cpu, case, 1).bits;
            for (device, made) in proof::on_every_device(&PAGES, case, 2) {
                let Ok(made) = made else { panic!("test: {}: {device} did not fit it", case.name) };
                let differing = reference.iter().zip(&made.bits).filter(|(a, b)| a != b).count();
                assert_eq!((differing, made.bits.len()), (0, reference.len()), "{} on {device}: {differing} floats differ", case.name);
            }
        }
    }
}
