//! The fit's proof: the frames, the shapes they arrive in, and the engine's own result for each. The crate's
//! tests and the `pass-fit` validator check every device against these, so a device is proven by running it.

use std::num::NonZeroU32;

use continuum_blocks::{Region, RegionRefusal, Regions};

use continuum_frame::{Edges, Pixels, Rotation};

use super::{plane, Across, Down, Fit, FitRefused, Fitting, Framed, Norm, Target};
use crate::resample::Filter;
use crate::{Cpu, Device, On, Ran, Refused};

#[cfg_attr(feature = "metal", path = "proof/metal.rs")]
#[cfg_attr(not(feature = "metal"), path = "proof/none.rs")]
mod gpu;

/// One frame, one way of fitting it, and what the engine makes of it.
pub struct Case {
    pub name: &'static str,
    /// The frame's width and height.
    pub frame: [u32; 2],
    pub pixels: Pixels,
    /// The part to fit, in pixels: left, top, width, height.
    pub crop: [u32; 4],
    /// The fitted width and height.
    pub to: [u32; 2],
    pub filter: Filter,
    pub norm: Norm,
    /// FNV-1a 64 over the floats the engine's `img_tool::resize`, `from_u8` and `normalize` made from this
    /// frame (fork 48986cbee, `tools/mtmd/mtmd-image.cpp` built as it stands with clang -O3 on the M5,
    /// 2026-12-24; the harness is in the pull request that added this).
    pub engine: u64,
}

const HALVES: Norm = Norm { mean: [0.5; 3], std: [0.5; 3] };
const CLIP: Norm = Norm { mean: [0.481_454_66, 0.457_827_5, 0.408_210_73], std: [0.268_629_55, 0.261_302_6, 0.275_777_1] };

pub const CASES: [Case; 5] = [
    Case { name: "a screen, shrunk", frame: [1280, 720], pixels: Pixels::Rgba8, crop: [0, 0, 1280, 720], to: [896, 504], filter: Filter::Bicubic, norm: HALVES, engine: 0x2bb8_636f_67c5_79da },
    Case { name: "a small frame, grown", frame: [320, 240], pixels: Pixels::Bgra8, crop: [0, 0, 320, 240], to: [448, 336], filter: Filter::Bicubic, norm: CLIP, engine: 0xe33b_7ca5_512d_6c19 },
    Case { name: "a region of a screen", frame: [1280, 720], pixels: Pixels::Bgra8, crop: [301, 77, 613, 409], to: [448, 308], filter: Filter::Bicubic, norm: HALVES, engine: 0x8472_dd3a_f1f4_7fb6 },
    Case { name: "another filter", frame: [640, 480], pixels: Pixels::Rgba8, crop: [0, 0, 640, 480], to: [224, 224], filter: Filter::Bilinear, norm: CLIP, engine: 0xb3cc_2faf_29b8_ec82 },
    Case { name: "a thumbnail", frame: [1920, 1080], pixels: Pixels::Rgba8, crop: [0, 0, 1920, 1080], to: [28, 28], filter: Filter::Bicubic, norm: HALVES, engine: 0x3a87_041a_a70c_de58 },
];

/// The proof frame's sample `channel` at `at`: gradients, hard edges and fine detail, the same here and in the
/// engine run that made each case's `engine`.
pub fn shade(at: [u32; 2], channel: u32) -> u8 {
    let [x, y] = at;
    let edge = if (x / 40 + y / 24).is_multiple_of(2) { 96 } else { 0 };
    ((x * 31 + y * 17 + channel * 101 + (x ^ y) * 7 + edge) % 256) as u8 // the remainder is below 256
}

/// Why a case did not prove a device.
#[derive(Debug, thiserror::Error)]
pub enum Unproven {
    #[error("the case names a zero size")]
    ZeroSize,
    #[error(transparent)]
    Fit(#[from] FitRefused),
    #[error(transparent)]
    Device(#[from] Refused),
    #[error(transparent)]
    Region(#[from] RegionRefusal),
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

impl Case {
    /// Rows are padded, as a real surface's are, so a kernel that ignores the stride is caught.
    fn stride(&self) -> u32 {
        self.frame[0] * 4 + 64
    }

    pub fn layout(&self) -> Option<(Framed, Target)> {
        let size = (NonZeroU32::new(self.frame[0])?, NonZeroU32::new(self.frame[1])?);
        // a part is fractions of the surface (`continuum_frame::Region`); these are whole pixels over its size
        let [left, top, right, bottom] = [(0, 0, 0), (1, 1, 1), (0, 2, 0), (1, 3, 1)].map(|(from, more, over)| {
            let pixel = if more == from { self.crop[from] } else { self.crop[from] + self.crop[more] };
            pixel as f32 / self.frame[over] as f32
        });
        let part = continuum_frame::Region::new(Edges { left, top, right, bottom }).ok()?;
        let framed = Framed { size, stride: NonZeroU32::new(self.stride())?, pixels: self.pixels, rotation: Rotation::R0, part };
        Some((framed, Target { width: NonZeroU32::new(self.to[0])?, height: NonZeroU32::new(self.to[1])?, filter: self.filter, norm: self.norm }))
    }

    /// The whole proof frame in this case's layout.
    pub fn frame(&self, regions: &dyn Regions) -> Result<Region, Unproven> {
        let [width, height] = self.frame;
        let stride = self.stride() as usize;
        let mut region = regions.region(stride * height as usize)?;
        let Some((order, _)) = plane(self.pixels) else {
            return Err(FitRefused::Layout { pixels: self.pixels, rotation: Rotation::R0 }.into());
        };
        for (y, row) in region.as_mut_slice().chunks_exact_mut(stride).take(height as usize).enumerate() {
            for (x, stored) in row.chunks_exact_mut(4).take(width as usize).enumerate() {
                for (channel, at) in order.into_iter().enumerate() {
                    stored[at as usize] = shade([x as u32, y as u32], channel as u32); // within the frame's u32 sizes
                }
                stored[3] = 255;
            }
        }
        Ok(region)
    }
}

/// `case`'s frame fitted on `device`, `runs` times over the same regions.
pub fn fitted<D: Device>(device: &D, regions: &dyn Regions, case: &Case, runs: usize) -> Result<Fitted, Unproven>
where
    Across: On<D>,
    Down: On<D>,
{
    let (framed, target) = case.layout().ok_or(Unproven::ZeroSize)?;
    let source = case.frame(regions)?;
    let fit = Fit::compile(device)?;
    let mut fitting = Fitting::new(regions, framed, target)?;
    let mut out = regions.region(fitting.fitted_bytes())?;
    let ran = (0..runs).map(|_| fit.run(device, &source, &mut fitting, &mut out)).collect::<Result<Vec<_>, _>>()?;
    let bits: Vec<u32> = out.as_slice()[..fitting.fitted_bytes()].chunks_exact(4).map(|f| u32::from_ne_bytes([f[0], f[1], f[2], f[3]])).collect();
    let hash = bits.iter().flat_map(|float| float.to_le_bytes()).fold(0xcbf2_9ce4_8422_2325, |hash: u64, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3));
    Ok(Fitted { bits, hash, ran })
}

/// `case` fitted on every device this node has, each by name, the reference first.
pub fn on_every_device(regions: &dyn Regions, case: &Case, runs: usize) -> Vec<(&'static str, Result<Fitted, Unproven>)> {
    std::iter::once(("cpu", fitted(&Cpu, regions, case, runs))).chain(gpu::proven(regions, case, runs)).collect()
}
