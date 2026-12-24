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

fn across(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Across>(&bound)?;
    let frame = &bound.reads[0][p.plane as usize..];
    let axis = Axis::of(tables, p.across);
    let (pixel, order) = (p.pixel as usize, [p.red as usize, p.green as usize, p.blue as usize]);
    let into = &mut bound.writes[0][p.into as usize * 4..];
    for (row, working) in into.chunks_exact_mut(p.wide as usize * 4).take(p.rows as usize).enumerate() {
        let line = &frame[(p.top as usize + row) * p.stride as usize + p.left as usize * pixel..];
        for (out, stored) in working.chunks_exact_mut(4).enumerate() {
            let (first, taps) = axis.taps(out);
            let mut sums = [HALF; 3];
            for (weight, sample) in taps.iter().zip(line[first * pixel..].chunks_exact(pixel)) {
                for (sum, at) in sums.iter_mut().zip(order) {
                    *sum = sum.wrapping_add(i32::from(sample[at]).wrapping_mul(*weight));
                }
            }
            stored.copy_from_slice(&[settle(sums[0], PRECISION_BITS), settle(sums[1], PRECISION_BITS), settle(sums[2], PRECISION_BITS), 255]);
        }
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
