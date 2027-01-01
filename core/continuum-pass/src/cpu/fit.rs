//! The fit's kernels on the CPU: the reference its device sources reproduce.
//!
//! Every sum is integer, so the order its terms are added in changes no bit. Each loop here adds them in the
//! order a CPU is fastest at (bytes side by side, by one weight, a whole row at a time), so the compiler takes
//! many at a step; a device's source takes its own order and makes the same bits.

use super::Bound;
use crate::fit::planes::{DownLuma, DownPlanes, LumaParams, PlaneParams, FINE_BITS, FINE_HALF, FINE_MAX, MATRIX_BITS};
use crate::fit::{Across, Down, FitParams, TapsAt};
use crate::resample::PRECISION_BITS;
use crate::{Cpu, Kernel, On, Refused};

impl On<Cpu> for Across {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = across;
}

impl On<Cpu> for Down {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = down;
}

impl On<Cpu> for DownPlanes {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = down_planes;
}

impl On<Cpu> for DownLuma {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = down_luma;
}

/// A fixed-point sum starts at one half, so the shift rounds.
const HALF: i32 = 1 << (PRECISION_BITS - 1);

/// A fixed-point sum with `bits` fraction bits as a sample.
fn settle(sum: i32, bits: u32) -> u8 {
    (sum >> bits).clamp(0, 255) as u8
}

/// A resampling sum as a sample with its fraction bits, clamped to `0..=FINE_MAX`: what reaches the matrix is
/// inside the range its sums were bounded for, whatever a filter's overshoot made of the sum.
#[inline(always)]
fn fine(sum: i32) -> i32 {
    (sum >> (PRECISION_BITS - FINE_BITS)).clamp(0, FINE_MAX)
}

/// One colour of a pixel from its fine luma and chroma, by that colour's row of the matrix. The row's constant
/// carries the half that rounds the shift.
#[inline(always)]
fn coloured(row: &[i32], [y, u, v]: [i32; 3]) -> u8 {
    let sum = row[0].wrapping_mul(y).wrapping_add(row[1].wrapping_mul(u)).wrapping_add(row[2].wrapping_mul(v)).wrapping_add(row[3]);
    settle(sum, MATRIX_BITS + FINE_BITS)
}

/// One axis's table in the words: per output sample, the first input sample it reads and its weights.
#[derive(Clone, Copy)]
struct Axis<'a> {
    reach: usize,
    spans: &'a [i32],
    weights: &'a [i32],
}

impl<'a> Axis<'a> {
    fn of(tables: &'a [i32], at: TapsAt) -> Self {
        Self { reach: at.reach as usize, spans: &tables[at.spans as usize..], weights: &tables[at.weights as usize..] }
    }

    fn taps(self, out: usize) -> (usize, &'a [i32]) {
        let (first, count) = (self.spans[out * 2] as usize, self.spans[out * 2 + 1] as usize);
        (first, &self.weights[out * self.reach..][..count])
    }
}

/// What a kernel is handed: its parameters and the tables as words.
fn handed<'a, K: Kernel>(bound: &Bound<'a>) -> Result<(K::Params, &'a [i32]), Refused> {
    let malformed = Refused::Malformed { kernel: K::NAME };
    let params = bytemuck::try_pod_read_unaligned(bound.params).map_err(|_| Refused::Malformed { kernel: K::NAME })?;
    let tables = bytemuck::try_cast_slice(bound.reads[1]).map_err(|_| malformed)?;
    Ok((params, tables))
}

/// The fixed-point sum of each byte of an `S`-byte sample over a run of samples `step` bytes apart, the first
/// at the start of `run` and one for each of `taps`. Samples side by side (a surface upright or upside down)
/// are cut at a fixed width, which the compiler takes several of at a step; a quarter-turned surface's are a
/// stride apart, and its last need not have a stride of bytes after it. `None` where the run ends inside a
/// sample: a sum is never made of fewer samples than its taps.
#[inline(always)]
fn weighed<const S: usize>(taps: &[i32], run: &[u8], step: usize) -> Option<[i32; S]> {
    let mut sums = [HALF; S];
    let mut weigh = |sample: &[u8; S], weight: i32| {
        for (sum, byte) in sums.iter_mut().zip(sample) {
            *sum = sum.wrapping_add(i32::from(*byte).wrapping_mul(weight));
        }
    };
    if step == S {
        let (samples, _) = run.get(..taps.len() * S)?.as_chunks::<S>();
        taps.iter().zip(samples).for_each(|(weight, sample)| weigh(sample, *weight));
    } else {
        for (tap, weight) in taps.iter().enumerate() {
            weigh(run.get(tap * step..)?.first_chunk::<S>()?, *weight);
        }
    }
    Some(sums)
}

fn across(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Across>(&bound)?;
    match p.pixel() {
        1 => across_by::<1>(bound, &p, tables),
        2 => across_by::<2>(bound, &p, tables),
        4 => across_by::<4>(bound, &p, tables),
        _ => Err(Refused::Malformed { kernel: Across::NAME }),
    }
}

/// [`across`] over samples of `S` bytes: every byte of a sample is summed, and a working pixel takes the three
/// its order names.
fn across_by<const S: usize>(bound: Bound<'_>, p: &FitParams, tables: &[i32]) -> Result<(), Refused> {
    let malformed = || Refused::Malformed { kernel: Across::NAME };
    let (frame, order) = (bound.reads[0], [p.red, p.green, p.blue].map(|at| at as usize));
    if p.wide == 0 || order.iter().any(|at| *at >= S) {
        return Err(malformed());
    }
    let axis = Axis::of(tables, p.across);
    let (step, stride) = (p.along as usize, p.next as usize);
    let into = &mut bound.writes[0][p.into as usize * 4..];
    for (row, working) in into.chunks_exact_mut(p.wide as usize * 4).take(p.rows as usize).enumerate() {
        let line = frame.get(p.origin as usize + row * stride..).ok_or_else(malformed)?;
        for (out, stored) in working.chunks_exact_mut(4).enumerate() {
            let (first, taps) = axis.taps(out);
            let sums: [i32; S] = line.get(first * step..).and_then(|run| weighed(taps, run, step)).ok_or_else(malformed)?;
            stored.copy_from_slice(&[settle(sums[order[0]], PRECISION_BITS), settle(sums[order[1]], PRECISION_BITS), settle(sums[order[2]], PRECISION_BITS), 255]);
        }
    }
    Ok(())
}

/// One fitted row's sums down the working rows: onto `sums`, one for each byte of a working row and each
/// starting at `half`, the bytes of the row at each of `taps` by its weight. A whole row at a time is bytes side
/// by side by one weight, which the compiler takes sixteen of at a step; walking each pixel's column takes one.
/// `None` where the rows end before the last tap's.
fn summed(sums: &mut [i32], rows: &[u8], (first, taps): (usize, &[i32]), half: i32) -> Option<()> {
    sums.fill(half);
    for (tap, weight) in taps.iter().enumerate() {
        let row = rows.get((first + tap) * sums.len()..)?.get(..sums.len())?;
        for (sum, sample) in sums.iter_mut().zip(row) {
            *sum = sum.wrapping_add(i32::from(*sample).wrapping_mul(*weight));
        }
    }
    Some(())
}

fn down(bound: Bound<'_>) -> Result<(), Refused> {
    let malformed = || Refused::Malformed { kernel: Down::NAME };
    let (p, tables) = handed::<Down>(&bound)?;
    let working = bound.reads[0];
    let axis = Axis::of(tables, p.down);
    let shades = &tables[p.shades as usize..];
    let wide = p.wide as usize;
    if wide == 0 {
        return Err(malformed());
    }
    let fitted: &mut [f32] = bytemuck::try_cast_slice_mut(&mut *bound.writes[0]).map_err(|_| malformed())?;
    let (step, plane) = (p.fitted.step as usize, p.fitted.plane as usize);
    let mut sums = vec![0i32; wide * 4];
    for row in 0..p.tall as usize {
        summed(&mut sums, working, axis.taps(row), HALF).ok_or_else(malformed)?;
        for (column, sums) in sums.chunks_exact(4).enumerate() {
            // a working pixel is red, green, blue and a byte nothing reads
            let &[red, green, blue, _] = sums else { return Err(malformed()) };
            for (channel, sum) in [red, green, blue].into_iter().enumerate() {
                let stored = fitted.get_mut((row * wide + column) * step + channel * plane).ok_or_else(malformed)?;
                *stored = f32::from_bits(shades[channel * 256 + usize::from(settle(sum, PRECISION_BITS))] as u32);
            }
        }
    }
    Ok(())
}

fn down_luma(bound: Bound<'_>) -> Result<(), Refused> {
    let malformed = || Refused::Malformed { kernel: DownLuma::NAME };
    let (p, tables): (LumaParams, _) = handed::<DownLuma>(&bound)?;
    let working = bound.reads[0];
    let axis = Axis::of(tables, p.down);
    let level = tables.get(p.level as usize..).and_then(|from| from.first_chunk::<256>()).ok_or_else(malformed)?;
    let (wide, tall) = (p.wide as usize, p.tall as usize);
    let plane = wide.checked_mul(tall).filter(|plane| wide > 0 && *plane <= bound.writes[0].len()).ok_or_else(malformed)?;
    let mut sums = vec![0i32; wide * 4];
    for (row, made) in bound.writes[0][..plane].chunks_exact_mut(wide).enumerate() {
        summed(&mut sums, working, axis.taps(row), HALF).ok_or_else(malformed)?;
        // a working pixel of a one-byte plane is that sample three times: the first is read
        for (sample, sums) in made.iter_mut().zip(sums.chunks_exact(4)) {
            *sample = level[usize::from(settle(sums[0], PRECISION_BITS))] as u8;
        }
    }
    Ok(())
}

fn down_planes(bound: Bound<'_>) -> Result<(), Refused> {
    let malformed = || Refused::Malformed { kernel: DownPlanes::NAME };
    let (p, tables): (PlaneParams, _) = handed::<DownPlanes>(&bound)?;
    let working = bound.reads[0];
    let (luma, chroma) = (Axis::of(tables, p.luma), Axis::of(tables, p.chroma));
    // the matrix is a row of four words for each of the three colours a pixel stores
    let matrix = tables.get(p.matrix as usize..).and_then(|from| from.first_chunk::<12>()).ok_or_else(malformed)?;
    let shades = &tables[p.shades as usize..];
    let (wide, v_channel) = (p.wide as usize, p.v_channel as usize);
    if wide == 0 || v_channel >= 4 {
        return Err(malformed());
    }
    let rows_from = |pixel: u32| working.get(pixel as usize * 4..).ok_or_else(malformed);
    let (u_rows, v_rows) = (rows_from(p.u_rows)?, rows_from(p.v_rows)?);
    // where the surface interleaves U and V they share working rows, and one sum serves both
    let shared = p.v_rows == p.u_rows;
    let fitted: &mut [f32] = bytemuck::try_cast_slice_mut(&mut *bound.writes[0]).map_err(|_| malformed())?;
    let (step, plane) = (p.fitted.step as usize, p.fitted.plane as usize);
    let mut sums = [(); 3].map(|()| vec![0i32; wide * 4]);
    for row in 0..p.tall as usize {
        let (luma, chroma) = (luma.taps(row), chroma.taps(row));
        let [of_y, of_u, of_v] = &mut sums;
        summed(of_y, working, luma, FINE_HALF).ok_or_else(malformed)?;
        summed(of_u, u_rows, chroma, FINE_HALF).ok_or_else(malformed)?;
        if !shared {
            summed(of_v, v_rows, chroma, FINE_HALF).ok_or_else(malformed)?;
        }
        let of_v = if shared { &*of_u } else { &*of_v };
        for out in 0..wide {
            let yuv = [fine(of_y[out * 4]), fine(of_u[out * 4]), fine(of_v[out * 4 + v_channel])];
            for (channel, weights) in matrix.chunks_exact(4).enumerate() {
                let stored = fitted.get_mut((row * wide + out) * step + channel * plane).ok_or_else(malformed)?;
                *stored = f32::from_bits(shades[channel * 256 + usize::from(coloured(weights, yuv))] as u32);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::planes::matrix;
    use continuum_frame::{Matrix, Range, Siting, Stated, Yuv};

    fn every_standard() -> impl Iterator<Item = Yuv> {
        let ranges = |matrix| [Range::Limited, Range::Full].map(|range| Yuv { matrix, range, siting: Siting::Center, stated: Stated::Reported });
        [Matrix::Bt601, Matrix::Bt709, Matrix::Bt2020].into_iter().flat_map(ranges)
    }

    // what this catches: a resampled sample reaching the matrix outside the range its sums were bounded for
    // (Cormac's ask on #6556). A bicubic filter overshoots at an edge, so a plane's sum can be below zero or
    // above 255; the matrix's 32-bit bound holds only for a sample inside 0..=FINE_MAX.
    #[test]
    fn a_resampling_sum_reaches_the_matrix_clamped() {
        let one = 1i32 << PRECISION_BITS; // a sample of 1 in a resampling sum's units
        for (sum, sample) in [(i32::MIN, 0), (-1, 0), (0, 0), (128 * one, 128 << FINE_BITS), (255 * one, FINE_MAX), (300 * one, FINE_MAX), (i32::MAX, FINE_MAX)] {
            assert_eq!(fine(sum), sample, "a sum of {sum}");
        }
    }

    // what this catches: a fixed-point matrix that is not the surface's own (a wrong constant, a weight rounded
    // away, a range mixed up in one colour only, which grey cannot show). Over a grid of codes in every
    // standard and range, the integer colour is the contract's float matrix to within one 8-bit step.
    #[test]
    fn the_fixed_point_matrix_is_the_contracts_within_one_step() {
        let codes = || (0..=255u8).step_by(15);
        for yuv in every_standard() {
            let (words, exact): (Vec<i32>, _) = (matrix(yuv).collect(), yuv.to_rgb());
            for (y, u, v) in codes().flat_map(|y| codes().flat_map(move |u| codes().map(move |v| (y, u, v)))) {
                for (colour, (row, weights)) in words.chunks_exact(4).zip(exact).enumerate() {
                    let made = coloured(row, [y, u, v].map(|code| i32::from(code) << FINE_BITS));
                    let [of_y, of_u, of_v, constant] = weights.map(f64::from);
                    let exactly = of_y * f64::from(y) + of_u * f64::from(u) + of_v * f64::from(v) + 255.0 * constant;
                    let wanted = exactly.round().clamp(0.0, 255.0);
                    assert!((f64::from(made) - wanted).abs() <= 1.0, "{yuv:?} colour {colour} of ({y}, {u}, {v}): made {made}, the contract's is {exactly:.3}");
                }
            }
        }
    }

    // what this catches: a tap dropped at the frame's end. A quarter-turned surface is walked a stride at a
    // time, so its last sample can have fewer than a stride of bytes after it; cut into whole strides, that
    // sample would vanish from the sum and the picture's edge would darken with no error. A run that ends
    // inside a sample is refused, never summed short, a stride apart or side by side.
    #[test]
    fn a_run_that_ends_with_the_frame_is_summed_to_its_last_sample() {
        let taps = [3, 5, 7];
        let run: Vec<u8> = (1..=24).collect();
        // three samples of three bytes each: a stride of ten apart (at 0, 10 and 20), then side by side
        let sums = |step: usize| [0usize, 1, 2].map(|byte| HALF + 3 * i32::from(run[byte]) + 5 * i32::from(run[step + byte]) + 7 * i32::from(run[2 * step + byte]));
        for ends in [23, 24] {
            assert_eq!(weighed::<3>(&taps, &run[..ends], 10), Some(sums(10)), "a frame of {ends} bytes");
        }
        assert_eq!(weighed::<3>(&taps, &run[..22], 10), None, "the frame ends inside the last sample");
        assert_eq!(weighed::<3>(&taps, &run, 3), Some(sums(3)));
        assert_eq!(weighed::<3>(&taps, &run[..8], 3), None, "side by side, the frame ends inside the last sample");
    }
}
