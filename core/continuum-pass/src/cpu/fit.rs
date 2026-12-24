//! The fit's kernels on the CPU: the reference its device sources reproduce.

use super::Bound;
use crate::fit::{Across, Down, FitParams};
use crate::resample::PRECISION_BITS;
use crate::{Cpu, Kernel, On, Refused};

impl On<Cpu> for Across {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = across;
}

impl On<Cpu> for Down {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = down;
}

/// A fixed-point sum starts at one half, so the shift rounds.
const HALF: i32 = 1 << (PRECISION_BITS - 1);

/// A fixed-point sum as a sample.
fn settle(sum: i32) -> u8 {
    (sum >> PRECISION_BITS).clamp(0, 255) as u8
}

/// What both kernels are handed: their parameters and the tables as words.
fn handed<'a, K: Kernel>(bound: &Bound<'a>) -> Result<(FitParams, &'a [i32]), Refused> {
    let malformed = Refused::Malformed { kernel: K::NAME };
    let params = bytemuck::try_pod_read_unaligned(bound.params).map_err(|_| Refused::Malformed { kernel: K::NAME })?;
    let tables = bytemuck::try_cast_slice(bound.reads[1]).map_err(|_| malformed)?;
    Ok((params, tables))
}

fn across(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Across>(&bound)?;
    let frame = bound.reads[0];
    let (spans, weights) = (&tables[p.across_spans as usize..], &tables[p.across_weights as usize..]);
    let (pixel, order) = (p.pixel as usize, [p.red as usize, p.green as usize, p.blue as usize]);
    for (row, working) in bound.writes[0].chunks_exact_mut(p.wide as usize * 4).take(p.rows as usize).enumerate() {
        let line = &frame[(p.top as usize + row) * p.stride as usize + p.left as usize * pixel..];
        for (out, stored) in working.chunks_exact_mut(4).enumerate() {
            let (first, count) = (spans[out * 2] as usize, spans[out * 2 + 1] as usize);
            let taps = &weights[out * p.across_reach as usize..][..count];
            let mut sums = [HALF; 3];
            for (weight, sample) in taps.iter().zip(line[first * pixel..].chunks_exact(pixel)) {
                for (sum, at) in sums.iter_mut().zip(order) {
                    *sum = sum.wrapping_add(i32::from(sample[at]).wrapping_mul(*weight));
                }
            }
            stored.copy_from_slice(&[settle(sums[0]), settle(sums[1]), settle(sums[2]), 255]);
        }
    }
    Ok(())
}

fn down(bound: Bound<'_>) -> Result<(), Refused> {
    let (p, tables) = handed::<Down>(&bound)?;
    let working = bound.reads[0];
    let (spans, weights) = (&tables[p.down_spans as usize..], &tables[p.down_weights as usize..]);
    let shades = &tables[p.shades as usize..];
    let wide = p.wide as usize;
    let fitted: &mut [f32] = bytemuck::try_cast_slice_mut(&mut *bound.writes[0]).map_err(|_| Refused::Malformed { kernel: Down::NAME })?;
    for (row, fitted) in fitted.chunks_exact_mut(wide * 3).take(p.tall as usize).enumerate() {
        let (first, count) = (spans[row * 2] as usize, spans[row * 2 + 1] as usize);
        let taps = &weights[row * p.down_reach as usize..][..count];
        for (out, stored) in fitted.chunks_exact_mut(3).enumerate() {
            let mut sums = [HALF; 3];
            for (tap, weight) in taps.iter().enumerate() {
                let sample = &working[((first + tap) * wide + out) * 4..];
                for (channel, sum) in sums.iter_mut().enumerate() {
                    *sum = sum.wrapping_add(i32::from(sample[channel]).wrapping_mul(*weight));
                }
            }
            for (channel, (stored, sum)) in stored.iter_mut().zip(sums).enumerate() {
                *stored = f32::from_bits(shades[channel * 256 + usize::from(settle(sum))] as u32);
            }
        }
    }
    Ok(())
}
