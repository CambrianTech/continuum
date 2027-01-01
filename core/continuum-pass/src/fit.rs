//! [`Fit`]: a frame made ready for a vision projector, where the frame lies.
//!
//! A projector reads float samples at a size it chooses, resampled and normalized the way its reference image
//! processor does. Made on the CPU that is a decode, a resize and a normalize per frame; here it is a few
//! kernels in one submission over the frame's own bytes: resample each plane across, then resample down, make
//! colour where the layout is not already colour, and normalize. A part of the frame
//! ([`continuum_frame::Region`]) is an offset into it and costs nothing.
//!
//! What a frame is comes from `continuum-frame`, the contract every producer and consumer shares: its
//! [`continuum_frame::Pixels`], its [`continuum_frame::Rotation`] and the part of it to fit. Every layout of the contract is
//! read as it lies: packed colour, and luma with half-size chroma in one plane or two ([`planes`]). A turned
//! surface is read turned: its rotation is which stored axis each pass runs along and which taps are reversed,
//! decided once when the fitting is made, so it is never copied upright and costs what an upright one does.
//!
//! For packed colour the result is the engine's own, bit for bit: Pillow's two fixed-point passes
//! ([`crate::resample`]), then `(sample / 255 - mean) / std` read from a table of the 256 values a sample can
//! take, in the engine's layout (rows of interleaved red, green, blue floats).
//!
//! - [`Fit`]: the kernels compiled for a device, once.
//! - [`Fitting`]: one frame layout fitted to one target: its tables and its working rows, made once and reused
//!   for every frame of that layout.

use std::num::NonZeroU32;

use bytemuck::{Pod, Zeroable};
use continuum_blocks::{Region, RegionRefusal, Regions};
use continuum_frame::Pixels;

use crate::resample::{Filter, Lattice, Taps};
use crate::{Access, Device, Grid, Kernel, On, Pass, Ran, Read, Refused, Scope, Sealed, Slot};

pub(crate) mod frame; // where a frame's planes lie, and the samples a part covers
pub mod native;
pub mod luma; // a frame's luma alone, as a small upright byte plane
mod packed; // a part of a frame on its own, for one that leaves its node
pub use packed::Packed;
pub mod planes; // luma and chroma made colour at the projector's size
mod queued; // the fit as an owned submission that nobody waits on
#[cfg(any(test, feature = "test-fixtures"))]
pub mod proof; // the frames, shapes and engine results every device is checked against

pub use frame::{Framed, Plane};
pub use queued::{Applied, Dest, Feed, Laid, Landed, One, Rows, Submission, Unqueued, Within};
use frame::{halved, sited, upright, Layout, Reading, Reads};
use planes::{DownLuma, DownPlanes, LumaParams, PlaneParams};

/// A projector's normalization.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Norm {
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

impl Norm {
    /// Both the projector descriptor and the plan use this test before
    /// comparing a cache key or constructing a normalization table.
    pub fn validate(self) -> Result<(), FitRefused> {
        if self.mean.iter().all(|v| v.is_finite())
            && self.std.iter().all(|v| v.is_finite() && *v > 0.0)
        {
            Ok(())
        } else {
            Err(FitRefused::Normalization)
        }
    }
}

/// How a fitted frame's three colours lie.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    /// Each pixel's red, green and blue side by side: height x width x 3.
    Interleaved,
    /// All of red, then all of green, then all of blue: 3 x height x width, what a projector that takes planes
    /// reads. Written there by the kernel that makes each value; no pass moves them afterwards.
    Planar,
}

/// Where a fitted pixel's colours go, in floats: red at `step` times the pixel's place in row order, green and
/// blue each `plane` further on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct Lies {
    pub step: u32,
    pub plane: u32,
}

impl Channels {
    fn lies(self, wide: u32, tall: u32) -> Result<Lies, FitRefused> {
        // the last float's index must fit the 32 bits a device indexes by
        let plane = wide.checked_mul(tall).filter(|plane| plane.checked_mul(3).is_some()).ok_or(FitRefused::TooLarge)?;
        Ok(match self {
            Self::Interleaved => Lies { step: 3, plane: 1 },
            Self::Planar => Lies { step: 1, plane },
        })
    }
}

/// What a projector reads: its size, how its colours lie, and how its reference processor resamples and
/// normalizes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Target {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
    pub channels: Channels,
    pub filter: Filter,
    pub norm: Norm,
}

/// Where one axis's taps are in the tables: how many weights each output sample stores, where their spans
/// (first input sample and count, per output sample) start and where their weights start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct TapsAt {
    pub reach: u32,
    pub spans: u32,
    pub weights: u32,
}

/// What [`Across`] and [`Down`] read: where things are, in the units each kernel indexes by. Offsets into the
/// tables count 32-bit words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct FitParams {
    /// The byte of the part's first stored sample, from the frame region's start.
    pub origin: u32,
    /// Bytes from one sample to the next along the axis this pass resamples, and from one of its rows to the
    /// next: a pixel and a stride, or the other way round for a surface a quarter turn from upright.
    pub along: u32,
    pub next: u32,
    /// Where red, green and blue are in a pixel.
    pub red: u32,
    pub green: u32,
    pub blue: u32,
    /// The fitted width, and the working rows' width.
    pub wide: u32,
    /// How many working rows this plane makes: the rows of it the part covers.
    pub rows: u32,
    /// The fitted height.
    pub tall: u32,
    pub across: TapsAt,
    pub down: TapsAt,
    /// The 3 x 256 normalized values a sample can take, as float bits.
    pub shades: u32,
    /// The first working pixel this plane's rows are written from.
    pub into: u32,
    /// Where [`Down`] puts a fitted pixel's colours.
    pub fitted: Lies,
}

impl FitParams {
    /// A sample's own bytes: the smaller of the two steps, since a stride is never less than one sample.
    pub fn pixel(&self) -> u32 {
        self.along.min(self.next)
    }
}

/// Resample the part of one plane across: `rows` working rows of `wide` four-byte pixels.
pub struct Across;

impl Sealed for Across {}

impl Kernel for Across {
    const NAME: &'static str = "fit_across";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // frame, tables, working rows
    const GRID: bool = false; // its parameters say every size it reads and writes
    type Params = FitParams;
}

/// Resample packed colour's working rows down and normalize: `tall` rows of `wide` pixels of three floats.
pub struct Down;

impl Sealed for Down {}

impl Kernel for Down {
    const NAME: &'static str = "fit_down";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // working rows, tables, fitted
    const GRID: bool = false; // its parameters say every size it reads and writes
    type Params = FitParams;
}

/// Why a frame was not fitted.
#[derive(Debug, thiserror::Error)]
pub enum FitRefused {
    #[error("frame normalization requires finite means and positive finite deviations")]
    Normalization,
    #[error("no region for the fitting: {0}")]
    Region(#[from] RegionRefusal),
    #[error(transparent)]
    Pass(#[from] Refused),
    #[error("the frame holds {holds} bytes and this layout reads {reads}")]
    FrameShort { holds: usize, reads: usize },
    #[error("the fitted region holds {holds} bytes and the fit writes {writes}")]
    FittedShort { holds: usize, writes: usize },
    #[error("the working region holds {holds} bytes and the fit writes {writes}")]
    WorkingShort { holds: usize, writes: usize },
    #[error("a fitting this large is not addressable")]
    TooLarge,
    #[error("a {pixels:?} surface was described by {given} planes")]
    Planes { pixels: Pixels, given: usize },
    #[error("a submission of no fits")]
    NoFits,
    #[error("the luma of a packed colour surface is not made here: it has no luma plane")]
    LumaOfPacked,
    #[error("a native graph takes a projector's fit, and this plan makes a luma plane")]
    LumaNotNative,
    #[error("stage {stage} reads an output that is not held in its submission before it: {from:?}")]
    NotHeld { stage: usize, from: queued::Feed },
    #[error("stage {stage} needs {needs} bytes of a plane that holds {holds}")]
    PlaneShort { stage: usize, needs: usize, holds: usize },
    #[error("stage {stage} reads {from:?} as {reads:?} and it was made as {made:?}")]
    LaidDifferently { stage: usize, from: Feed, made: Laid, reads: Laid },
    #[error("stage {stage} reads {from:?}, a projector's colour: a filter reads planes of bytes")]
    NotAPlane { stage: usize, from: Feed },
}

/// The words every kernel of a fitting reads, built once: each table appended, its place returned.
#[derive(Default)]
struct Words(Vec<i32>);

impl Words {
    fn place(&mut self, words: impl IntoIterator<Item = i32>) -> Result<u32, FitRefused> {
        let at = u32::try_from(self.0.len()).map_err(|_| FitRefused::TooLarge)?;
        self.0.extend(words);
        Ok(at)
    }

    /// One axis's taps, placed: the upright picture's own, in the order the axis's bytes lie.
    fn taps(&mut self, axis: Reading, to: NonZeroU32, filter: Filter) -> Result<TapsAt, FitRefused> {
        let taps = Taps::over(axis.lattice, to, filter);
        let taps = if axis.backwards { taps.backwards(axis.lattice.samples) } else { taps };
        Ok(TapsAt { reach: taps.reach, spans: self.place(taps.spans.iter().flatten().copied())?, weights: self.place(taps.weights.iter().copied())? })
    }

    /// The words where every kernel of the fitting reads them: made once per layout, a few kilobytes.
    fn stored(self, regions: &dyn Regions) -> Result<crate::Coefficients, FitRefused> {
        let table_bytes = self.0.len().checked_mul(4).ok_or(FitRefused::TooLarge)?;
        let mut tables = regions.working(table_bytes)?;
        for (stored, word) in tables.as_mut_slice().chunks_exact_mut(4).zip(&self.0) {
            stored.copy_from_slice(&word.to_ne_bytes());
        }
        Ok(crate::Coefficients::new(tables, table_bytes))
    }

    /// The 3 x 256 values a sample can take once normalized, as float bits.
    fn shades(&mut self, norm: Norm) -> Result<u32, FitRefused> {
        self.place((0..3usize).flat_map(|channel| {
            let (mean, std) = (norm.mean[channel], norm.std[channel]);
            // the engine's own two steps, in its order, so each of the 256 values is its float exactly
            (0..=255u8).map(move |sample| ((f32::from(sample) / 255.0 - mean) / std).to_bits() as i32)
        }))
    }
}

impl Reads {
    /// Its [`Across`] step: `taps` along the axis the pass resamples, written from working pixel `into`.
    fn across(&self, across: TapsAt, wide: u32, into: u64) -> Result<FitParams, FitRefused> {
        let ([red, green, blue], walk) = (self.order, self.walk()?);
        let into = u32::try_from(into).map_err(|_| FitRefused::TooLarge)?;
        Ok(FitParams { origin: walk.origin, along: walk.along, next: walk.next, red, green, blue, wide, rows: walk.rows.get(), across, into, ..FitParams::zeroed() })
    }
}

/// A fitting's steps, in the shape its layout runs them.
enum Steps {
    Packed(FitParams),
    Planar(Box<Planar>),
    /// The luma plane across, then down into bytes ([`luma`]).
    Luma(FitParams, LumaParams),
}

/// What a plan makes of its layout: a projector's floats, or the luma plane alone at a size.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Makes {
    Colour(Target),
    Luma(NonZeroU32, NonZeroU32),
}

/// A planar fitting's steps: luma, then U (with V beside it in each pixel when `v` is `None`), then V where it
/// has its own plane, then all of them down into colour.
struct Planar {
    luma: FitParams,
    u: FitParams,
    v: Option<FitParams>,
    down: PlaneParams,
}

/// One frame layout fitted to one target: made once, reused for every frame of that layout.
pub struct Plan {
    framed: Framed,
    makes: Makes,

    steps: Steps,

    tables: crate::Coefficients,
    working_bytes: usize,
    reads: usize,
    writes: usize,
}

impl Plan {
    pub fn new(regions: &dyn Regions, framed: Framed, target: Target) -> Result<Self, FitRefused> {
        target.norm.validate()?;
        let (part, turn) = (framed.covered(), framed.rotation);
        let (wide, tall) = (target.width.get(), target.height.get());
        let fitted = target.channels.lies(wide, tall)?;
        let mut words = Words::default();
        // each plane's taps for the across pass, then for the down pass, and the working rows between them
        let taps = |words: &mut Words, (along, down): (Reading, Reading)| -> Result<(TapsAt, TapsAt, u64), FitRefused> {
            let rows = u64::from(down.lattice.samples.get());
            Ok((words.taps(along, target.width, target.filter)?, words.taps(down, target.height, target.filter)?, rows))
        };
        // every pixel-rate plane reads the part itself
        let whole = upright(turn, Lattice::whole(part.width), Lattice::whole(part.height));
        let (steps, working_rows, reads) = match framed.layout {
            Layout::Packed { plane, order, pixel } => {
                let colour = Reads { plane, turn, left: part.left, top: part.top, pixel, order, samples: part.width, rows: part.height };
                let (across, down, rows) = taps(&mut words, whole)?;
                let params = FitParams { tall, down, fitted, shades: words.shades(target.norm)?, ..colour.across(across, wide, 0)? };
                (Steps::Packed(params), rows, colour.until())
            }
            Layout::Planar { luma, u, v, yuv } => {
                let (shift_across, shift_down) = sited(yuv.siting);
                let ((left, chroma_across), (top, chroma_down)) = (halved(part.left, part.width, shift_across), halved(part.top, part.height, shift_down));
                let luma = Reads { plane: luma, turn, left: part.left, top: part.top, pixel: 1, order: [0; 3], samples: part.width, rows: part.height };
                // interleaved chroma is two-byte pixels, U then V; a plane each is one-byte pixels
                let chroma = |plane, pixel, order| Reads { plane, turn, left, top, pixel, order, samples: chroma_across.samples, rows: chroma_down.samples };
                let (u, v) = match v {
                    None => (chroma(u, 2, [0, 1, 0]), None),
                    Some(v) => (chroma(u, 1, [0; 3]), Some(chroma(v, 1, [0; 3]))),
                };
                let (luma_taps, luma_down, luma_rows) = taps(&mut words, whole)?;
                let (chroma_taps, chroma_down_taps, chroma_rows) = taps(&mut words, upright(turn, chroma_across, chroma_down))?;
                let (u_rows, v_rows) = (u64::from(wide) * luma_rows, u64::from(wide) * (luma_rows + chroma_rows));
                let steps = Planar {
                    luma: luma.across(luma_taps, wide, 0)?,
                    u: u.across(chroma_taps, wide, u_rows)?,
                    v: v.as_ref().map(|v| v.across(chroma_taps, wide, v_rows)).transpose()?,
                    down: PlaneParams {
                        wide,
                        tall,
                        luma: luma_down,
                        chroma: chroma_down_taps,
                        u_rows: u32::try_from(u_rows).map_err(|_| FitRefused::TooLarge)?,
                        v_rows: u32::try_from(if v.is_some() { v_rows } else { u_rows }).map_err(|_| FitRefused::TooLarge)?,
                        v_channel: u32::from(v.is_none()),
                        matrix: words.place(planes::matrix(yuv))?,
                        shades: words.shades(target.norm)?,
                        fitted,
                    },
                };
                let planes = [Some(&luma), Some(&u), v.as_ref()];
                let until = planes.into_iter().flatten().map(Reads::until).fold(0, u64::max);
                (Steps::Planar(Box::new(steps)), luma_rows + chroma_rows * if v.is_some() { 2 } else { 1 }, until)
            }
        };
        let bytes = |count: u64| usize::try_from(count).map_err(|_| FitRefused::TooLarge);
        let working_bytes = bytes(u64::from(wide) * working_rows * 4)?;
        Ok(Self { framed, makes: Makes::Colour(target), steps, tables: words.stored(regions)?, working_bytes, reads: bytes(reads)?, writes: bytes(u64::from(wide) * u64::from(tall) * 12)? })
    }

    /// Refused when `frame` holds fewer bytes than this fitting reads, or its output (`fitted` bytes long)
    /// fewer than it writes: what every kernel's parameters rest on.
    fn holds(&self, frame: usize, fitted: usize) -> Result<(), FitRefused> {
        if frame < self.reads {
            return Err(FitRefused::FrameShort { holds: frame, reads: self.reads });
        }
        if fitted < self.writes {
            return Err(FitRefused::FittedShort { holds: fitted, writes: self.writes });
        }
        Ok(())
    }

    /// The plane of bytes this plan makes, for a stage that reads it: a luma plane's grid, one byte a cell. A
    /// projector's colour is floats, which no filter port reads.
    fn plane(&self) -> Option<Laid> {
        match self.makes {
            Makes::Luma(wide, tall) => Some(Laid { grid: Grid { width: wide.get(), height: tall.get() }, channels: 1 }),
            Makes::Colour(_) => None,
        }
    }

    /// How many bytes this plan writes: three floats for each of `height` x `width` pixels however they lie, or
    /// one byte for each of a luma plane's.
    pub fn fitted_bytes(&self) -> usize {
        self.writes
    }

    /// How many bytes to lease for what this plan writes: [`fitted_bytes`](Self::fitted_bytes) up to a whole
    /// 4-byte word. A range lent to a device starts and ends on a word (Metal binds a range by words and leaves
    /// one that splits a word undefined), and a luma plane of an odd pixel count ends inside one: its lease is at
    /// most three bytes longer than the plane, and those are never written.
    pub fn leased_bytes(&self) -> usize {
        self.fitted_bytes().next_multiple_of(std::mem::size_of::<u32>())
    }

    /// Whether this is the plan of `framed` fitted to `target`: what an owner that keeps plans finds one by.
    pub fn is_for(&self, framed: &Framed, target: &Target) -> bool {
        self.framed == *framed && self.makes == Makes::Colour(*target)
    }
}

/// One exclusive set of intermediate rows. Concurrent views of the same layout
/// share the plan, including the tables, and never write each other's rows.
pub struct Fitting {
    plan: std::sync::Arc<Plan>,
    working: crate::Addressed<Region>,
}

impl Plan {
    /// Bytes of writable scratch per in-flight fit. The shared tables are already accounted for.
    pub fn working_bytes(&self) -> usize {
        self.working_bytes
    }

    /// The resource owner supplies the working tier for this submission.
    pub fn working(self: &std::sync::Arc<Self>, regions: &dyn Regions) -> Result<Fitting, FitRefused> {
        Ok(Fitting { plan: self.clone(), working: crate::Addressed::new(regions.working(self.working_bytes)?) })
    }
}

impl Fitting {
    pub fn new(regions: &dyn Regions, framed: Framed, target: Target) -> Result<Self, FitRefused> {
        std::sync::Arc::new(Plan::new(regions, framed, target)?).working(regions)
    }

    pub fn fitted_bytes(&self) -> usize {
        self.plan.fitted_bytes()
    }

    /// Bytes of working rows this holds: what letting it go gives back.
    pub fn working_bytes(&self) -> usize {
        self.plan.working_bytes
    }

    /// Whether these rows are `plan`'s.
    pub fn uses(&self, plan: &std::sync::Arc<Plan>) -> bool {
        std::sync::Arc::ptr_eq(&self.plan, plan)
    }
}

/// The fit's kernels, compiled for a device once.
pub struct Fit<D: Device> {
    across: Pass<Across, D>,
    down: Pass<Down, D>,
    down_planes: Pass<DownPlanes, D>,
    down_luma: Pass<DownLuma, D>,
}

/// A device with a source for every kernel of the fit.
pub trait Fits: Device {
    fn fit(&self) -> Result<Fit<Self>, Refused>;
}

impl<D: Device> Fits for D
where
    Across: On<D>,
    Down: On<D>,
    DownPlanes: On<D>,
    DownLuma: On<D>,
{
    fn fit(&self) -> Result<Fit<Self>, Refused> {
        Ok(Fit { across: Pass::compile(self)?, down: Pass::compile(self)?, down_planes: Pass::compile(self)?, down_luma: Pass::compile(self)? })
    }
}

impl<D: Device> Fit<D> {
    /// One plane's rows resampled across into the working rows.
    fn plane<'a>(&'a self, slots: &'a [Slot], plane: &'a FitParams) -> Result<crate::Step<'a, D>, Refused> {
        self.across.step(slots, plane, Grid { width: plane.wide, height: plane.rows })
    }

    /// Fit `frame` into `fitted`, both where they lie, as one submission.
    ///
    /// Refused before any device is called when `frame` holds fewer bytes than the fitting reads, or `fitted`
    /// fewer than it writes. The kernels' parameters rest on that: it is why a step is made only behind this
    /// entry ([`crate::Step`]).
    /// ```
    /// # use std::num::NonZeroU32;
    /// # use continuum_blocks::{fixtures::Pages, Regions, TierKind};
    /// # use continuum_frame::{CaptureSeq, CaptureTime, Device, FrameId, Generation, Pixels, Rotation, SourceId, SurfaceDesc};
    /// # use continuum_pass::fit::{Channels, FitRefused, Fits, Fitting, Framed, Norm, Plane, Target};
    /// # use continuum_pass::{resample::Filter, Cpu};
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// # let regions = Pages(TierKind::Unified);
    /// # let sized = |side: u32| NonZeroU32::new(side).ok_or("a zero size");
    /// # let surface = |side| Ok::<_, &str>(SurfaceDesc {
    /// #     id: FrameId { source: SourceId(0), generation: Generation(0), seq: CaptureSeq(0) },
    /// #     captured_at: CaptureTime(0),
    /// #     size: (sized(side)?, sized(side)?),
    /// #     rotation: Rotation::R0,
    /// #     device: Device(0),
    /// #     pixels: Pixels::Rgba8,
    /// # });
    /// // a 4 x 4 frame of one colour, where its producer stored it
    /// let mut frame = regions.region(4 * 4 * 4)?;
    /// for pixel in frame.as_mut_slice()[..4 * 4 * 4].chunks_exact_mut(4) {
    ///     pixel.copy_from_slice(&[51, 102, 204, 255]);
    /// }
    /// let rows = |side: u32| Ok::<_, &str>([Plane { offset: 0, stride: sized(side * 4)? }]);
    /// let target = Target { width: sized(2)?, height: sized(2)?, channels: Channels::Interleaved, filter: Filter::Bicubic, norm: Norm { mean: [0.0; 3], std: [1.0; 3] } };
    ///
    /// let fit = Cpu.fit()?;
    /// let mut fitting = Fitting::new(&regions, Framed::of(&surface(4)?, &rows(4)?, continuum_frame::Region::WHOLE)?, target)?;
    /// let mut fitted = regions.region(fitting.fitted_bytes())?;
    /// fit.run(&Cpu, &frame, &mut fitting, &mut fitted)?;
    /// let floats: Vec<f32> = fitted.as_slice()[..fitting.fitted_bytes()].chunks_exact(4).map(|f| f32::from_ne_bytes([f[0], f[1], f[2], f[3]])).collect();
    /// assert_eq!(floats, [0.2, 0.4, 0.8].repeat(2 * 2)); // 2 x 2 pixels of (51, 102, 204) / 255
    ///
    /// // the same frame said to be 512 x 512: more than its region holds, so nothing runs
    /// let mut larger = Fitting::new(&regions, Framed::of(&surface(512)?, &rows(512)?, continuum_frame::Region::WHOLE)?, target)?;
    /// let refused = fit.run(&Cpu, &frame, &mut larger, &mut fitted);
    /// assert!(matches!(refused, Err(FitRefused::FrameShort { reads: 1_048_576, .. })));
    /// # Ok(()) }
    /// ```
    pub fn run<'f>(&self, device: &D, frame: impl Into<Read<'f>>, fitting: &mut Fitting, fitted: &mut Region) -> Result<Ran, FitRefused> {
        let frame = frame.into();
        fitting.plan.holds(frame.len(), fitted.len())?;
        let Fitting { plan, working } = fitting;
        let Plan { steps, .. } = plan.as_ref();
        self.submit(device, &mut Scope { shared: &[frame, Read::Tables(&plan.tables)], held: &mut [crate::Writable::Scratch(working), fitted.into()], lent: &mut [] }, steps, Slot::Held(1))
    }

    /// As [`Fit::run`], into a range lent by its owner (an engine's graph input on the device): the fitted
    /// frame is written there where it lies, and nothing copies it afterwards.
    pub fn run_into<'f>(&self, device: &D, frame: impl Into<Read<'f>>, fitting: &mut Fitting, fitted: D::Lent<'_>) -> Result<Ran, FitRefused> {
        let frame = frame.into();
        fitting.plan.holds(frame.len(), D::lent_len(&fitted))?;
        let Fitting { plan, working } = fitting;
        let Plan { steps, .. } = plan.as_ref();
        self.submit(device, &mut Scope { shared: &[frame, Read::Tables(&plan.tables)], held: &mut [crate::Writable::Scratch(working)], lent: &mut [fitted] }, steps, Slot::Lent(0))
    }

    /// One submission over `scope` (the frame and the tables shared, the working rows held first), the fitted
    /// frame written to `fitted`.
    fn submit(&self, device: &D, scope: &mut Scope<'_, '_, D>, steps: &Steps, fitted: Slot) -> Result<Ran, FitRefused> {
        Ok(self.steps_at(steps, &At::nth(0, fitted), |steps| device.run(scope, steps))?)
    }

    /// A plan's steps over the slots `at` names, in order, each validated before `go` is called.
    fn steps_at<'a, R>(&'a self, steps: &'a Steps, at: &'a At, go: impl FnOnce(&[crate::Step<'a, D>]) -> Result<R, Refused>) -> Result<R, Refused> {
        let At { reads, makes } = at;
        // The layout fixes the number of passes. Lend a stack slice for the duration of submission.
        match steps {
            Steps::Packed(colour) => {
                let down = self.down.step(makes, colour, Grid { width: colour.wide, height: colour.tall })?;
                go(&[self.plane(reads, colour)?, down])
            }
            Steps::Planar(planar) => {
                let Planar { luma, u, v, down } = &**planar;
                let y = self.plane(reads, luma)?;
                let uv = self.plane(reads, u)?;
                let last = self.down_planes.step(makes, down, Grid { width: down.wide, height: down.tall })?;
                match v {
                    Some(v) => go(&[y, uv, self.plane(reads, v)?, last]),
                    None => go(&[y, uv, last]),
                }
            }
            Steps::Luma(across, down) => {
                let last = self.down_luma.step(makes, down, Grid { width: down.wide, height: down.tall })?;
                go(&[self.plane(reads, across)?, last])
            }
        }
    }
}

/// Where one fit's regions are in a submission's scope: what each plane's pass binds, and what the pass down binds.
struct At {
    reads: [Slot; 3],
    makes: [Slot; 3],
}

impl At {
    /// Fit `nth` of a submission over one frame: the frame shared first, each fit's tables after it in order, each
    /// fit's working rows held in order, and its fitted frame at `fitted`.
    fn nth(nth: usize, fitted: Slot) -> Self {
        Self::of(nth + 1, nth, fitted)
    }

    /// A fit over the frame shared first, its tables shared at `tables`, its working rows held at `working`, and
    /// its fitted frame at `fitted`.
    fn of(tables: usize, working: usize, fitted: Slot) -> Self {
        let (frame, tables, working) = (Slot::Shared(0), Slot::Shared(tables), Slot::Held(working));
        Self { reads: [frame, tables, working], makes: [working, tables, fitted] }
    }
}

#[cfg(test)]
mod tests;
