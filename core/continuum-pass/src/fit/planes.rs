//! The planar tail of the fit: luma and chroma, each resampled in its own plane at its own size, become colour
//! only at the projector's size.
//!
//! A YUV surface is fitted without ever being an RGB image at its own size: [`super::Across`] resamples each
//! plane across where it lies (chroma has half the samples, so half the work), and [`DownPlanes`] resamples
//! each down, applies the surface's own matrix ([`continuum_frame::Yuv::to_rgb`]) to the three results, and
//! normalizes. Resampling and the matrix are both linear, so their order changes the result only by rounding
//! and by where out-of-range colour is clamped; the planes keep [`FINE_BITS`] fraction bits into the matrix
//! so the rounding is not paid twice. Every step is integer, so a device makes the reference's bits.

use bytemuck::{Pod, Zeroable};
use continuum_frame::Yuv;

use super::{Lies, TapsAt};
use crate::resample::PRECISION_BITS;
use crate::{Access, Kernel, Sealed};

/// Fraction bits a resampled sample keeps into the matrix.
pub const FINE_BITS: u32 = 6;
/// The most a sample is when it reaches the matrix: 255 with its fraction bits. Every device clamps a
/// resampling sum to `0..=FINE_MAX` first, so a filter's overshoot never reaches the matrix.
pub const FINE_MAX: i32 = 255 << FINE_BITS;
/// Fraction bits of a matrix weight. With [`FINE_BITS`] the widest a colour's sum gets while it is added up,
/// BT.2020 limited blue before its constant, is 4.4e8: in 32 bits at every step, so no device relies on how a
/// signed sum wraps (checked for every standard by `every_standards_sum_stays_in_32_bits_as_it_is_added`).
pub const MATRIX_BITS: u32 = 13;

/// What [`DownPlanes`] reads. Offsets into the tables count 32-bit words; rows count working pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct PlaneParams {
    /// The fitted width (and every working row's), and the fitted height.
    pub wide: u32,
    pub tall: u32,
    /// Each plane's taps down.
    pub luma: TapsAt,
    pub chroma: TapsAt,
    /// The first working pixel of the rows holding U, and of those holding V. Luma's rows start at zero.
    pub u_rows: u32,
    pub v_rows: u32,
    /// Which byte of a working pixel holds V: 1 where U and V share rows, 0 where V has its own.
    pub v_channel: u32,
    /// The twelve words of [`matrix`].
    pub matrix: u32,
    /// The 3 x 256 normalized values a sample can take, as float bits.
    pub shades: u32,
    /// Where a fitted pixel's colours go.
    pub fitted: Lies,
}

/// Resample the working rows of each plane down, make colour of them and normalize: three floats for each of
/// `tall` x `wide` pixels, where [`PlaneParams::fitted`] puts them.
pub struct DownPlanes;

impl Sealed for DownPlanes {}

impl Kernel for DownPlanes {
    const NAME: &'static str = "fit_down_planes";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // working rows, tables, fitted
    const GRID: bool = false; // its parameters say every size it reads and writes
    type Params = PlaneParams;
}

/// The surface's matrix as the kernel's twelve words: for red, green and blue, the weights of Y, U and V with
/// [`MATRIX_BITS`] fraction bits, then the constant in the units of the sum (a sample is 0 to 255 with
/// [`FINE_BITS`] fraction bits) with the half that rounds the final shift already in it.
pub(crate) fn matrix(yuv: Yuv) -> impl Iterator<Item = i32> {
    let weight = f64::from(1u32 << MATRIX_BITS);
    let unit = 255.0 * f64::from(1u32 << (MATRIX_BITS + FINE_BITS));
    let half = 1i32 << (MATRIX_BITS + FINE_BITS - 1);
    yuv.to_rgb().into_iter().flat_map(move |[y, u, v, constant]| {
        // each is a few units at most: far inside i32
        let fixed = |value: f32, scale: f64| (f64::from(value) * scale).round() as i32;
        [fixed(y, weight), fixed(u, weight), fixed(v, weight), fixed(constant, unit) + half]
    })
}

/// A resampling sum starts here, so the shift that keeps [`FINE_BITS`] rounds.
pub const FINE_HALF: i32 = 1 << (PRECISION_BITS - FINE_BITS - 1);

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{Matrix, Range, Siting, Stated};

    // what this catches: a matrix weight or a fraction width raised until a colour's sum leaves 32 bits (Cormac's
    // ask on #6556): the pixel would come out another colour with no error, and differently on a device where a
    // signed sum does not wrap. A sample reaches the matrix inside 0..=FINE_MAX and each step of the sum is
    // linear in the three of them, so every step's extremes are at the eight corners of that range.
    #[test]
    fn every_standards_sum_stays_in_32_bits_as_it_is_added() {
        let mut widest = 0i64;
        for matrix_of in [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020] {
            for range in [Range::Limited, Range::Full] {
                let words: Vec<i64> = matrix(Yuv { matrix: matrix_of, range, siting: Siting::Center, stated: Stated::Reported }).map(i64::from).collect();
                for (colour, row) in words.chunks_exact(4).enumerate() {
                    for corner in 0..8u32 {
                        let at = |plane: u32| if corner >> plane & 1 == 1 { i64::from(FINE_MAX) } else { 0 };
                        // the kernels' own order: luma's term, then U's, then V's, then the constant
                        let terms = [row[0] * at(0), row[1] * at(1), row[2] * at(2), row[3]];
                        let mut sum = 0i64;
                        for term in terms {
                            sum += term;
                            for step in [term, sum] {
                                assert!(i32::try_from(step).is_ok(), "{matrix_of:?} {range:?} colour {colour} corner {corner:03b}: {step} is outside 32 bits");
                                widest = widest.max(step.abs());
                            }
                        }
                    }
                }
            }
        }
        // the number MATRIX_BITS's doc states, so a change to either is seen in the other
        assert!((430_000_000..450_000_000).contains(&widest), "the widest step is {widest}");
    }
}

/// What [`DownLuma`] reads. Offsets into the tables count 32-bit words.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
#[repr(C)]
pub struct LumaParams {
    /// The plane's width, which is the working rows' width, and its height.
    pub wide: u32,
    pub tall: u32,
    pub down: TapsAt,
    /// The 256 full-range values a sample can take.
    pub level: u32,
}

/// Resample the working rows down into the plane: one full-range byte a pixel, rows of `wide`.
pub struct DownLuma;

impl Sealed for DownLuma {}

impl Kernel for DownLuma {
    const NAME: &'static str = "fit_down_luma";
    const BINDS: &'static [Access] = &[Access::Read, Access::Read, Access::Write]; // working rows, tables, plane
    const GRID: bool = false; // its parameters say every size it reads and writes
    type Params = LumaParams;
}

/// A stored sample's full-range value: limited range puts black at 16 and white at 235.
pub(crate) fn level(range: continuum_frame::Range) -> [u8; 256] {
    let mut level = [0u8; 256];
    for (sample, full) in level.iter_mut().enumerate() {
        *full = match (range, sample) {
            (continuum_frame::Range::Full, _) => sample as u8, // 0..256
            (continuum_frame::Range::Limited, ..=16) => 0,
            (continuum_frame::Range::Limited, 235..) => 255,
            // rounded: (sample - 16) * 255 / 219, at most 254 below 235
            (continuum_frame::Range::Limited, _) => (((sample - 16) * 255 + 109) / 219) as u8,
        };
    }
    level
}
