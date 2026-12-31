//! The fit's proof: the frames, the shapes they arrive in, and the engine's own result for each layout the
//! engine reads. The crate's tests and the `pass-fit` validator check every device against these, so a device
//! is proven by running it.

use std::num::NonZeroU32;

use continuum_blocks::{Region, RegionRefusal, Regions};

use continuum_frame::{CaptureSeq, CaptureTime, Device, Edges, FrameId, Generation, Matrix, Pixels, Range, Rotation, Siting, SourceId, Stated, SurfaceDesc, Yuv};

use super::{Channels, Fit, FitRefused, Fits, Fitting, Framed, Landed, Norm, Plan, Plane, Submission, Target};
use crate::resample::Filter;
use crate::{Cpu, Hold, Kept, Queues, Ran, Refused};

#[cfg_attr(feature = "metal", path = "proof/metal.rs")]
#[cfg_attr(not(feature = "metal"), path = "proof/none.rs")]
mod gpu;
pub mod watched; // a device that completes at once and says when its lent range was let go

/// One frame, one way of fitting it, and what the engine makes of it.
pub struct Case {
    pub name: &'static str,
    /// The picture's width and height, upright: what a mind sees.
    pub frame: [u32; 2],
    pub pixels: Pixels,
    /// The part of the upright picture to fit, in pixels: left, top, width, height.
    pub crop: [u32; 4],
    /// The fitted width and height.
    pub to: [u32; 2],
    pub filter: Filter,
    pub norm: Norm,
    /// How the fitted colours lie. The values are the same either way, so a planar case is held to the
    /// interleaved one's.
    pub channels: Channels,
    /// How the producer stored the picture: the turn that makes its surface upright. The picture is the same
    /// whatever the turn, so a turned packed case is held to the engine's result for the upright one.
    pub turn: Rotation,
    /// FNV-1a 64 over the floats the engine's `img_tool::resize`, `from_u8` and `normalize` made from this
    /// frame (fork 48986cbee, `tools/mtmd/mtmd-image.cpp` built as it stands with clang -O3 on the M5,
    /// 2026-12-24; the harness is in the pull request that added this). `None` for a layout the engine does
    /// not read: it takes packed colour only, so a planar frame has no engine result to equal.
    pub engine: Option<u64>,
}

const HALVES: Norm = Norm { mean: [0.5; 3], std: [0.5; 3] };
const CLIP: Norm = Norm { mean: [0.481_454_66, 0.457_827_5, 0.408_210_73], std: [0.268_629_55, 0.261_302_6, 0.275_777_1] };

/// What a hardware decoder reports for HD video, a software one for a webcam, and a 4K stream's default.
const VIDEO: Yuv = Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported };
const WEBCAM: Yuv = Yuv { matrix: Matrix::Bt601, range: Range::Full, siting: Siting::Center, stated: Stated::Reported };
const WIDE: Yuv = Yuv { matrix: Matrix::Bt2020, range: Range::Limited, siting: Siting::TopLeft, stated: Stated::CodecDefault };

pub const CASES: [Case; 11] = [
    Case { name: "a screen, shrunk", frame: [1280, 720], pixels: Pixels::Rgba8, crop: [0, 0, 1280, 720], to: [896, 504], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R0, engine: Some(0x2bb8_636f_67c5_79da) },
    Case { name: "a small frame, grown", frame: [320, 240], pixels: Pixels::Bgra8, crop: [0, 0, 320, 240], to: [448, 336], filter: Filter::Bicubic, norm: CLIP, channels: Channels::Interleaved, turn: Rotation::R0, engine: Some(0xe33b_7ca5_512d_6c19) },
    Case { name: "a region of a screen", frame: [1280, 720], pixels: Pixels::Bgra8, crop: [301, 77, 613, 409], to: [448, 308], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R0, engine: Some(0x8472_dd3a_f1f4_7fb6) },
    Case { name: "another filter", frame: [640, 480], pixels: Pixels::Rgba8, crop: [0, 0, 640, 480], to: [224, 224], filter: Filter::Bilinear, norm: CLIP, channels: Channels::Interleaved, turn: Rotation::R0, engine: Some(0xb3cc_2faf_29b8_ec82) },
    Case { name: "a thumbnail", frame: [1920, 1080], pixels: Pixels::Rgba8, crop: [0, 0, 1920, 1080], to: [28, 28], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R0, engine: Some(0x3a87_041a_a70c_de58) },
    Case { name: "a camera frame, shrunk", frame: [1280, 720], pixels: Pixels::Nv12(VIDEO), crop: [0, 0, 1280, 720], to: [896, 504], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R0, engine: None },
    Case { name: "an odd part of an odd webcam frame", frame: [641, 481], pixels: Pixels::I420(WEBCAM), crop: [301, 77, 333, 211], to: [448, 284], filter: Filter::Bicubic, norm: CLIP, channels: Channels::Interleaved, turn: Rotation::R0, engine: None },
    Case { name: "a small video frame, grown", frame: [320, 240], pixels: Pixels::Nv12(WIDE), crop: [0, 0, 320, 240], to: [448, 336], filter: Filter::Bilinear, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R0, engine: None },
    Case { name: "a region of a screen stored upside down", frame: [1280, 720], pixels: Pixels::Bgra8, crop: [301, 77, 613, 409], to: [448, 308], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R180, engine: Some(0x8472_dd3a_f1f4_7fb6) },
    Case { name: "a phone's camera, held upright", frame: [720, 1280], pixels: Pixels::Nv12(VIDEO), crop: [0, 0, 720, 1280], to: [504, 896], filter: Filter::Bicubic, norm: HALVES, channels: Channels::Interleaved, turn: Rotation::R90, engine: None },
    Case { name: "an odd part of a webcam turned the other way", frame: [480, 640], pixels: Pixels::I420(WEBCAM), crop: [77, 301, 211, 333], to: [284, 448], filter: Filter::Bicubic, norm: CLIP, channels: Channels::Interleaved, turn: Rotation::R270, engine: None },
];

/// The proof frame's sample `channel` at `at`: gradients, hard edges and fine detail, the same here and in the
/// engine run that made each case's `engine`.
pub fn shade(at: [u32; 2], channel: u32) -> u8 {
    let [x, y] = at;
    let edge = if (x / 40 + y / 24).is_multiple_of(2) { 96 } else { 0 };
    ((x * 31 + y * 17 + channel * 101 + (x ^ y) * 7 + edge) % 256) as u8 // the remainder is below 256
}

/// The planar proof frame's luma at `at`: [`shade`]'s edges and fine detail, between 72 and 184. With [`tint`]
/// that keeps every pixel inside every standard's gamut, so a case measures the fit and never where
/// out-of-range colour happened to be clamped.
pub fn luma(at: [u32; 2]) -> u8 {
    (72 + u32::from(shade(at, 0)) * 112 / 255) as u8 // 72 to 184
}

/// The planar proof frame's chroma sample `channel` (1 or 2) at `at` in the half-size plane: ramps that turn,
/// between 104 and 152, as real chroma is smooth where luma is not.
pub fn tint(at: [u32; 2], channel: u32) -> u8 {
    let [x, y] = at;
    let ramp = ((x * (4 - channel) + y * channel + channel * 128) % 510).abs_diff(255);
    (104 + ramp * 48 / 255) as u8 // 104 to 152
}

/// An upright proof surface of `size` in `pixels`: the first frame of a source of its own.
pub fn surface(size: (NonZeroU32, NonZeroU32), pixels: Pixels) -> SurfaceDesc {
    let id = FrameId { source: SourceId(0), generation: Generation(0), seq: CaptureSeq(0) };
    SurfaceDesc { id, captured_at: CaptureTime(0), size, rotation: Rotation::R0, device: Device(0), pixels }
}

/// Where the stored sample at `at` of a plane `size` samples as stored lies in the upright plane, for a
/// surface that `turn` makes upright (clockwise: at `R90` the stored left edge is the upright top).
fn upright_at(turn: Rotation, [width, height]: [u32; 2], [column, row]: [u32; 2]) -> [u32; 2] {
    match turn {
        Rotation::R0 => [column, row],
        Rotation::R90 => [height - 1 - row, column],
        Rotation::R180 => [width - 1 - column, height - 1 - row],
        Rotation::R270 => [row, width - 1 - column],
    }
}

/// A frame, how it is laid out and what to fit it to.
pub struct Fittable<'a> {
    pub frame: &'a Region,
    pub framed: Framed,
    pub target: Target,
}

/// Why a case did not prove a device.
#[derive(Debug, thiserror::Error)]
pub enum Unproven {
    #[error("the case names a zero size or a part outside its frame")]
    Shape,
    #[error(transparent)]
    Fit(#[from] FitRefused),
    #[error(transparent)]
    Device(#[from] Refused),
    #[error(transparent)]
    Region(#[from] RegionRefusal),
    #[error("the device took a submission and its landing was dropped untold")]
    NeverLanded,
}

/// What a device made of a case.
pub struct Fitted {
    /// The fitted floats, as bits.
    pub bits: Vec<u32>,
    /// FNV-1a 64 over them, to compare with [`Case::engine`].
    pub hash: u64,
    /// What each run cost, in order.
    pub ran: Vec<Ran>,
}

/// Rows are padded and planes are apart, as a real surface's are, so a kernel that ignores a stride or a
/// plane's offset is caught.
const PAD: u32 = 64;

impl Case {
    /// The surface's width and height as the producer stored it: the picture's, a quarter turn back.
    fn stored(&self) -> [u32; 2] {
        let [width, height] = self.frame;
        match self.turn {
            Rotation::R0 | Rotation::R180 => [width, height],
            Rotation::R90 | Rotation::R270 => [height, width],
        }
    }

    /// Each plane of this case's surface: where it lies, its stored width and height, and how many bytes a
    /// pixel is.
    pub(super) fn planes(&self) -> Vec<(Plane, [u32; 2], u32)> {
        let stored = self.stored();
        let half = stored.map(|extent| extent.div_ceil(2));
        let shapes = match self.pixels {
            Pixels::Rgba8 | Pixels::Bgra8 => vec![(stored, 4)],
            Pixels::Nv12(_) => vec![(stored, 1), (half, 2)],
            Pixels::I420(_) => vec![(stored, 1), (half, 1), (half, 1)],
        };
        let mut offset = 0;
        let lie = |(size, pixel): ([u32; 2], u32)| {
            let stride = NonZeroU32::MIN.saturating_add(size[0] * pixel + PAD - 1);
            let plane = Plane { offset, stride };
            offset += stride.get() * size[1] + PAD;
            (plane, size, pixel)
        };
        shapes.into_iter().map(lie).collect()
    }

    fn part(&self) -> Result<continuum_frame::Region, Unproven> {
        // a part is fractions of the surface (`continuum_frame::Region`); these are whole pixels over its size
        let [left, top, right, bottom] = [(0, 0, 0), (1, 1, 1), (0, 2, 0), (1, 3, 1)].map(|(from, more, over)| {
            let pixel = if more == from { self.crop[from] } else { self.crop[from] + self.crop[more] };
            pixel as f32 / self.frame[over] as f32
        });
        continuum_frame::Region::new(Edges { left, top, right, bottom }).map_err(|_| Unproven::Shape)
    }

    /// The case's surface as its producer describes it.
    pub(super) fn surface(&self) -> Result<SurfaceDesc, Unproven> {
        let [width, height] = self.stored();
        let size = NonZeroU32::new(width).zip(NonZeroU32::new(height)).ok_or(Unproven::Shape)?;
        Ok(SurfaceDesc { rotation: self.turn, ..surface(size, self.pixels) })
    }

    pub fn target(&self) -> Result<Target, Unproven> {
        let (width, height) = NonZeroU32::new(self.to[0]).zip(NonZeroU32::new(self.to[1])).ok_or(Unproven::Shape)?;
        Ok(Target { width, height, channels: self.channels, filter: self.filter, norm: self.norm })
    }

    pub fn layout(&self) -> Result<(Framed, Target), Unproven> {
        let planes: Vec<Plane> = self.planes().into_iter().map(|(plane, ..)| plane).collect();
        Ok((Framed::of(&self.surface()?, &planes, self.part()?)?, self.target()?))
    }

    /// The whole proof picture in this case's layout, stored the way its turn says: each stored sample is the
    /// picture's sample at the place the turn brings it to.
    pub fn frame(&self, regions: &dyn Regions) -> Result<Region, Unproven> {
        let planes = self.planes();
        let bytes = planes.iter().map(|(plane, size, _)| plane.offset + plane.stride.get() * size[1]).max().ok_or(Unproven::Shape)?;
        let mut region = regions.region(bytes as usize)?;
        for (index, (plane, size, pixel)) in planes.into_iter().enumerate() {
            let [width, height] = size;
            let rows = region.as_mut_slice()[plane.offset as usize..].chunks_exact_mut(plane.stride.get() as usize);
            for (y, row) in rows.take(height as usize).enumerate() {
                for (x, stored) in row.chunks_exact_mut(pixel as usize).take(width as usize).enumerate() {
                    let at = upright_at(self.turn, size, [x as u32, y as u32]); // within the frame's u32 sizes
                    match (self.pixels, index) {
                        (Pixels::Rgba8, _) => stored.copy_from_slice(&[shade(at, 0), shade(at, 1), shade(at, 2), 255]),
                        (Pixels::Bgra8, _) => stored.copy_from_slice(&[shade(at, 2), shade(at, 1), shade(at, 0), 255]),
                        (Pixels::Nv12(_) | Pixels::I420(_), 0) => stored[0] = luma(at),
                        (Pixels::Nv12(_), _) => stored.copy_from_slice(&[tint(at, 1), tint(at, 2)]),
                        (Pixels::I420(_), plane) => stored[0] = tint(at, plane as u32), // plane 1 or 2
                    }
                }
            }
        }
        Ok(region)
    }

    /// An upright planar case's picture made colour the long way: every pixel converted at the picture's own
    /// size from its luma and the chroma sample of its cell, by the contract's matrix in floats. What a decoder
    /// that hands out RGB would have given the engine. `None` for a case that is colour already.
    pub fn long_way(&self, regions: &dyn Regions) -> Option<Result<(Framed, Region), Unproven>> {
        let to_rgb = self.pixels.yuv()?.to_rgb();
        let [width, height] = self.frame;
        let stride = NonZeroU32::MIN.saturating_add(width * 4 + PAD - 1);
        let made = || {
            let mut region = regions.region((stride.get() * height) as usize)?;
            for (y, row) in region.as_mut_slice().chunks_exact_mut(stride.get() as usize).enumerate() {
                for (x, stored) in row.chunks_exact_mut(4).take(width as usize).enumerate() {
                    let (at, cell) = ([x as u32, y as u32], [x as u32 / 2, y as u32 / 2]); // within the frame's u32 sizes
                    let [luma, u, v] = [luma(at), tint(cell, 1), tint(cell, 2)].map(|sample| f32::from(sample) / 255.0);
                    let colour = to_rgb.map(|row| ((row[0] * luma + row[1] * u + row[2] * v + row[3]) * 255.0).round().clamp(0.0, 255.0) as u8);
                    stored.copy_from_slice(&[colour[0], colour[1], colour[2], 255]);
                }
            }
            let size = NonZeroU32::new(width).zip(NonZeroU32::new(height)).ok_or(Unproven::Shape)?;
            let framed = Framed::of(&surface(size, Pixels::Rgba8), &[Plane { offset: 0, stride }], self.part()?)?;
            Ok((framed, region))
        };
        Some(made())
    }
}

/// `shot` fitted on `device`, `runs` times over the same regions.
pub fn fit_of<D: Fits>(device: &D, regions: &dyn Regions, shot: &Fittable<'_>, runs: usize) -> Result<Fitted, Unproven> {
    let (fit, frame) = (device.fit()?, shot.frame);
    let mut fitting = Fitting::new(regions, shot.framed, shot.target)?;
    let mut out = regions.region(fitting.fitted_bytes())?;
    let ran = (0..runs).map(|_| fit.run(device, frame, &mut fitting, &mut out)).collect::<Result<Vec<_>, _>>()?;
    let bits = bits(&out.as_slice()[..fitting.fitted_bytes()]);
    let hash = bits.iter().flat_map(|float| float.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    Ok(Fitted { bits, hash, ran })
}

/// `case`'s frame fitted on `device`, `runs` times over the same regions.
pub fn fitted<D: Fits>(device: &D, regions: &dyn Regions, case: &Case, runs: usize) -> Result<Fitted, Unproven> {
    let (framed, target) = case.layout()?;
    fit_of(device, regions, &Fittable { frame: &case.frame(regions)?, framed, target }, runs)
}

/// The whole luma plane of `case`'s frame made `to` wide and tall on `device`: its bytes, with the plane's place in
/// the frame and the frame itself for a caller that checks them against another reduction. `None` for a packed
/// case, which has no luma plane.
pub fn luma_of<D: Fits>(device: &D, regions: &dyn Regions, case: &Case, to: (NonZeroU32, NonZeroU32)) -> Result<Option<Luma>, Unproven> {
    let (mut framed, _) = case.layout()?;
    if case.pixels.yuv().is_none() {
        return Ok(None);
    }
    framed.part = continuum_frame::Region::WHOLE;
    let [Some(plane), ..] = framed.planes() else { return Err(Unproven::Shape) };
    let frame = case.frame(regions)?;
    let plan = std::sync::Arc::new(Plan::luma(regions, framed, to)?);
    let (mut fitting, mut out) = (plan.working(regions)?, regions.region(plan.fitted_bytes())?);
    device.fit()?.run(device, &frame, &mut fitting, &mut out)?;
    Ok(Some(Luma { made: out.as_slice()[..plan.fitted_bytes()].to_vec(), framed, plane, frame }))
}

/// A device's luma plane of a case, and what it was made from.
pub struct Luma {
    pub made: Vec<u8>,
    pub framed: Framed,
    pub plane: Plane,
    pub frame: Region,
}

/// `case` fitted on every device this node has, each by name, the reference first.
pub fn on_every_device(regions: &dyn Regions, case: &Case, runs: usize) -> Vec<(&'static str, Result<Fitted, Unproven>)> {
    std::iter::once(("cpu", fitted(&Cpu, regions, case, runs))).chain(gpu::proven(regions, case, runs)).collect()
}

/// Where a lent range starts in its owner's memory, as a graph input lies inside its buffer: one channel of
/// the fitted frame's floats in, so never at the buffer's first byte and a whole float along.
pub fn lent_at(fitting: &Fitting) -> usize {
    fitting.fitted_bytes() / 3
}

/// The floats of `bytes`, as bits.
pub(crate) fn bits(bytes: &[u8]) -> Vec<u32> {
    bytes.chunks_exact(4).map(|f| u32::from_ne_bytes([f[0], f[1], f[2], f[3]])).collect()
}

/// A device that can stand in for the owner of a range it lends: memory of its own, written at [`lent_at`].
pub trait Lends: Fits {
    /// `frame` fitted into a range lent from memory the device holds apart from any region: the floats there.
    fn lent(&self, fit: &Fit<Self>, frame: &Region, fitting: &mut Fitting) -> Result<Vec<u32>, Unproven>;
}

impl Lends for Cpu {
    fn lent(&self, fit: &Fit<Self>, frame: &Region, fitting: &mut Fitting) -> Result<Vec<u32>, Unproven> {
        let at = lent_at(fitting);
        let mut owner = vec![0u8; at + fitting.fitted_bytes()]; // cold: a proof's stand-in for the engine's buffer
        fit.run_into(self, frame, fitting, &mut owner[at..])?;
        Ok(bits(&owner[at..]))
    }
}

/// `case`'s frame fitted on `device` into a range it lends.
pub fn lent<D: Lends>(device: &D, regions: &dyn Regions, case: &Case) -> Result<Vec<u32>, Unproven> {
    let (framed, target) = case.layout()?;
    device.lent(&device.fit()?, &case.frame(regions)?, &mut Fitting::new(regions, framed, target)?)
}

/// `case` fitted into a lent range on every device this node has, each by name, the reference first.
pub fn lent_on_every_device(regions: &dyn Regions, case: &Case) -> Vec<(&'static str, Result<Vec<u32>, Unproven>)> {
    std::iter::once(("cpu", lent(&Cpu, regions, case))).chain(gpu::lent(regions, case)).collect()
}

/// A frame as a reader holds it: one slot of a ring whose other slots belong to others, kept by the ring itself.
pub type Ringed = Kept<Region>;

/// What every byte of a proof's ring outside the held slot holds, so a kernel that reads outside the slot fits a
/// different picture.
pub const OTHERS: u8 = 0xa5;

/// `frame` copied into the middle slot of a ring of three, each neighbour as long as `before`.
pub fn ringed(regions: &dyn Regions, frame: &Region, before: usize) -> Result<Ringed, Unproven> {
    let mut ring = regions.region(before + frame.len() + before)?;
    ring.as_mut_slice().fill(OTHERS);
    ring.as_mut_slice()[before..before + frame.len()].copy_from_slice(frame.as_slice());
    let (base, mapped_len) = (ring.as_ptr(), ring.len());
    // SAFETY: a region's bytes lie where they are wherever the region is moved, for as long as it lives, and only
    // its exclusive borrow writes them: the hold owns it and lends no such borrow
    Ok(unsafe { Kept::new(ring, base, mapped_len, before..before + frame.len()) }?)
}

/// A landing told to a waiting proof: the submission and what the device said.
pub struct Told<D: Queues, H: Hold>(pub std::sync::mpsc::Sender<(Submission<D, H>, Result<Ran, Refused>)>);

impl<D: Queues, H: Hold> Landed<D, H> for Told<D, H>
where
    D::Permit: Send,
{
    fn landed(self, submission: Submission<D, H>, ran: Result<Ran, Refused>) {
        match self.0.send((submission, ran)) {
            Ok(()) => {}
            // nobody waits for it any more: the submission's memory is released here, its work over
            Err(unsent) => drop(unsent),
        }
    }
}

/// What each round of a queued proof left in its destination: the fitted floats, as bits.
pub type Rounds = Vec<Vec<u32>>;

/// A device that can stand in for the owner of a range it gives to a queued submission.
pub trait Queued: Fits + Queues {
    /// A permit over `len` bytes of memory the device's stand-in owner holds.
    fn permit(&self, regions: &dyn Regions, len: usize) -> Result<Self::Permit, Unproven>;

    /// What a landed submission left in its permit's first `len` bytes.
    fn bytes(permit: &Self::Permit, len: usize) -> Vec<u8>;

    /// Those bytes as floats, by their bits: the whole floats among them.
    fn floats(permit: &Self::Permit, len: usize) -> Vec<u32> {
        bits(&Self::bytes(permit, len))
    }
}

impl Queued for Cpu {
    fn permit(&self, regions: &dyn Regions, len: usize) -> Result<Region, Unproven> {
        Ok(regions.region(len)?)
    }

    fn bytes(permit: &Region, len: usize) -> Vec<u8> {
        permit.as_slice()[..len].to_vec()
    }
}

/// `case`'s frame, held as one slot of a ring, fitted on `device` by a queued submission, `rounds` times: each
/// round queues what the round before landed, so a landing that returned less than it was given fails the next.
pub fn queued<D: Queued>(device: &D, regions: &dyn Regions, case: &Case, rounds: usize) -> Result<Rounds, Unproven> {
    let (framed, target) = case.layout()?;
    let fitting = Fitting::new(regions, framed, target)?;
    let (fit, len) = (device.fit()?, fitting.fitted_bytes());
    // a slot is no page: the held frame starts a whole number of words into its mapping, off every page boundary
    let source = ringed(regions, &case.frame(regions)?, 4160)?;
    let mut submission = Submission::one(source, fitting, device.permit(regions, len)?);
    let mut made = Vec::with_capacity(rounds); // cold: a proof's results
    for _ in 0..rounds {
        let (tell, told) = std::sync::mpsc::channel();
        fit.queue(device, submission, Told(tell)).map_err(|unqueued| Unproven::from(unqueued.refused))?;
        let (landed, ran) = told.recv().map_err(|_| Unproven::NeverLanded)?;
        ran?;
        made.extend(landed.fits.first().map(|one| D::floats(&one.into, len)));
        submission = landed;
    }
    Ok(made)
}

/// `case` fitted by a queued submission on every device this node has, each by name, the reference first.
pub fn queued_on_every_device(regions: &dyn Regions, case: &Case, rounds: usize) -> Vec<(&'static str, Result<Rounds, Unproven>)> {
    std::iter::once(("cpu", queued(&Cpu, regions, case, rounds))).chain(gpu::queued(regions, case, rounds)).collect()
}
