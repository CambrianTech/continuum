//! The fit's kernels on the CPU: the reference its device sources reproduce.

use super::Bound;
use crate::fit::planes::{DownPlanes, PlaneParams, FINE_BITS, FINE_HALF, MATRIX_BITS};
use crate::fit::{Across, Down, TapsAt};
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

/// A fixed-point sum starts at one half, so the shift rounds.
const HALF: i32 = 1 << (PRECISION_BITS - 1);

/// A fixed-point sum with `bits` fraction bits as a sample.
fn settle(sum: i32, bits: u32) -> u8 {
    (sum >> bits).clamp(0, 255) as u8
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

/// The pixels at `out` in working rows `wide` pixels wide: one column of them.
#[derive(Clone, Copy)]
struct Column<'a> {
    rows: &'a [u8],
    wide: usize,
    out: usize,
}

impl Column<'_> {
    /// One fitted sample's sum down the column: byte `channel` of its pixel in each row from `first`, weighed
    /// by `taps`, starting from `half`.
    fn sum(self, channel: usize, (first, taps): (usize, &[i32]), half: i32) -> i32 {
        let weigh = |sum: i32, (tap, weight): (usize, &i32)| {
            let sample = self.rows[((first + tap) * self.wide + self.out) * 4 + channel];
            sum.wrapping_add(i32::from(sample).wrapping_mul(*weight))
        };
        taps.iter().enumerate().fold(half, weigh)
    }
}

/// What a kernel is handed: its parameters and the tables as words.
fn handed<'a, K: Kernel>(bound: &Bound<'a>) -> Result<(K::Params, &'a [i32]), Refused> {
    let malformed = Refused::Malformed { kernel: K::NAME };
    let params = bytemuck::try_pod_read_unaligned(bound.params).map_err(|_| Refused::Malformed { kernel: K::NAME })?;
    let tables = bytemuck::try_cast_slice(bound.reads[1]).map_err(|_| malformed)?;
    Ok((params, tables))
}

/// Each colour's fixed-point sum over a run of samples `step` bytes apart, the first at the start of `run` and
/// one for each of `weights`: one slice, cut every `step` bytes. The cuts are whole wherever `step` bytes
/// follow the last sample, which is everywhere but the frame's very end ([`weighed_to_the_end`]).
#[inline(always)]
fn weighed<'a>(weights: impl ExactSizeIterator<Item = &'a i32>, run: &[u8], step: usize, order: [usize; 3]) -> [i32; 3] {
    if run.len() < weights.len() * step {
        return weighed_to_the_end(weights, run.chunks(step), order);
    }
    let mut sums = [HALF; 3];
    for (weight, sample) in weights.zip(run.chunks_exact(step)) {
        for (sum, at) in sums.iter_mut().zip(order) {
            *sum = sum.wrapping_add(i32::from(sample[at]).wrapping_mul(*weight));
        }
    }
    sums
}

/// [`weighed`] where the frame ends inside the last sample's cut, so that cut is short. Out of line because it
/// is rare: only a pixel whose samples reach the frame's last bytes takes it.
#[cold]
#[inline(never)]
fn weighed_to_the_end<'a>(weights: impl Iterator<Item = &'a i32>, cuts: std::slice::Chunks<'_, u8>, order: [usize; 3]) -> [i32; 3] {
    let mut sums = [HALF; 3];
    for (weight, sample) in weights.zip(cuts) {
        for (sum, at) in sums.iter_mut().zip(order) {
            *sum = sum.wrapping_add(i32::from(sample[at]).wrapping_mul(*weight));
        }
    }
    sums
}

/// One upright row after another of the part resampled across. `summed` gives a pixel's sums from the byte its
/// row starts at, its first tap's sample and its taps: which way the bytes are walked is decided once, by
/// which `summed` this is, so the loop over a pixel's samples has no direction in it.
fn rows(p: &crate::fit::FitParams, tables: &[i32], into: &mut [u8], summed: impl Fn(usize, usize, &[i32]) -> [i32; 3]) {
    let axis = Axis::of(tables, p.across);
    let (upwards, stride) = (p.next < 0, p.next.unsigned_abs() as usize);
    for (row, working) in into[p.into as usize * 4..].chunks_exact_mut(p.wide as usize * 4).take(p.rows as usize).enumerate() {
        let line = if upwards { p.origin as usize - row * stride } else { p.origin as usize + row * stride };
        for (out, stored) in working.chunks_exact_mut(4).enumerate() {
            let (first, taps) = axis.taps(out);
            let sums = summed(line, first, taps);
            stored.copy_from_slice(&[settle(sums[0], PRECISION_BITS), settle(sums[1], PRECISION_BITS), settle(sums[2], PRECISION_BITS), 255]);
        }
    }
}

fn across(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Across>(&bound)?;
    let (frame, order) = (bound.reads[0], [p.red as usize, p.green as usize, p.blue as usize]);
    // A turned surface is walked backwards or sideways: each step is a direction and a 32-bit size, never one
    // signed 64-bit number. Measured on the M5, 2026-12-24, 1920 samples across to 28: the upright-only loop
    // this replaced took 2.98 ms with its steps as 32-bit sizes and 3.92 ms with them widened and signed.
    let step = p.along.unsigned_abs() as usize;
    if p.along < 0 {
        // Samples are read in the order their bytes lie: read backwards, the last tap's sample lies first.
        // The sums are integer, so the order they are added in changes no bit.
        rows(&p, tables, bound.writes[0], |line, first, taps| match (first + taps.len()).checked_sub(1) {
            Some(furthest) => weighed(taps.iter().rev(), &frame[line - furthest * step..], step, order),
            None => [HALF; 3], // a sum of no taps is the half it starts from
        });
    } else {
        rows(&p, tables, bound.writes[0], |line, first, taps| weighed(taps.iter(), &frame[line + first * step..], step, order));
    }
    Ok(())
}

fn down(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Down>(&bound)?;
    let working = bound.reads[0];
    let axis = Axis::of(tables, p.down);
    let shades = &tables[p.shades as usize..];
    let wide = p.wide as usize;
    let fitted: &mut [f32] = bytemuck::try_cast_slice_mut(&mut *bound.writes[0]).map_err(|_| Refused::Malformed { kernel: Down::NAME })?;
    for (row, fitted) in fitted.chunks_exact_mut(wide * 3).take(p.tall as usize).enumerate() {
        let taps = axis.taps(row);
        for (out, stored) in fitted.chunks_exact_mut(3).enumerate() {
            let column = Column { rows: working, wide, out };
            for (channel, stored) in stored.iter_mut().enumerate() {
                let sample = settle(column.sum(channel, taps, HALF), PRECISION_BITS);
                *stored = f32::from_bits(shades[channel * 256 + usize::from(sample)] as u32);
            }
        }
    }
    Ok(())
}

fn down_planes(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables): (PlaneParams, _) = handed::<DownPlanes>(&bound)?;
    let working = bound.reads[0];
    let (luma, chroma) = (Axis::of(tables, p.luma), Axis::of(tables, p.chroma));
    // the matrix is a row of four words for each of the three colours a pixel stores
    let (matrix, shades) = (&tables[p.matrix as usize..], &tables[p.shades as usize..]);
    let wide = p.wide as usize;
    let (u_rows, v_rows) = (&working[p.u_rows as usize * 4..], &working[p.v_rows as usize * 4..]);
    // a resampled sample with its fraction bits: 0 to 255, times 2^FINE_BITS
    let fine = |sum: i32| (sum >> (PRECISION_BITS - FINE_BITS)).clamp(0, 255 << FINE_BITS);
    let fitted: &mut [f32] = bytemuck::try_cast_slice_mut(&mut *bound.writes[0]).map_err(|_| Refused::Malformed { kernel: DownPlanes::NAME })?;
    for (row, fitted) in fitted.chunks_exact_mut(wide * 3).take(p.tall as usize).enumerate() {
        let (luma, chroma) = (luma.taps(row), chroma.taps(row));
        for (out, stored) in fitted.chunks_exact_mut(3).enumerate() {
            let column = |rows| Column { rows, wide, out };
            let y = fine(column(working).sum(0, luma, FINE_HALF));
            let u = fine(column(u_rows).sum(0, chroma, FINE_HALF));
            let v = fine(column(v_rows).sum(p.v_channel as usize, chroma, FINE_HALF));
            for ((channel, stored), row) in stored.iter_mut().enumerate().zip(matrix.chunks_exact(4)) {
                // the constant carries the half that rounds this shift
                let sum = row[0].wrapping_mul(y).wrapping_add(row[1].wrapping_mul(u)).wrapping_add(row[2].wrapping_mul(v)).wrapping_add(row[3]);
                let sample = settle(sum, MATRIX_BITS + FINE_BITS);
                *stored = f32::from_bits(shades[channel * 256 + usize::from(sample)] as u32);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a tap dropped at the frame's end. A turned surface is walked a stride at a time, so
    // the sample lying last can have fewer than a stride of bytes after it; cut into whole strides, that
    // sample would vanish from the sum and the picture's edge would darken with no error.
    #[test]
    fn a_run_that_ends_with_the_frame_is_summed_to_its_last_sample() {
        let (weights, order) = ([3, 5, 7], [0, 1, 2]);
        let run: Vec<u8> = (1..=24).collect();
        // three samples a stride of ten apart, three bytes each: at 0, 10 and 20
        let expected = [0usize, 1, 2].map(|colour| HALF + 3 * i32::from(run[colour]) + 5 * i32::from(run[10 + colour]) + 7 * i32::from(run[20 + colour]));
        for ends in [23, 24] {
            assert!(ends < weights.len() * 10, "the frame ends inside the last sample's stride");
            assert_eq!(weighed(weights.iter(), &run[..ends], 10, order), expected, "a frame of {ends} bytes");
        }
        // and with a whole stride after every sample, the same sums by the whole cuts
        let padded: Vec<u8> = run.iter().copied().chain([0; 6]).collect();
        assert_eq!(weighed(weights.iter(), &padded, 10, order), expected);
        // read backwards, the taps pair with the samples in the other order
        let backwards = [0usize, 1, 2].map(|colour| HALF + 7 * i32::from(run[colour]) + 5 * i32::from(run[10 + colour]) + 3 * i32::from(run[20 + colour]));
        assert_eq!(weighed(weights.iter().rev(), &run[..23], 10, order), backwards);
    }
}
