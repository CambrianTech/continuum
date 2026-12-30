//! A 3x3 convolution of one plane: blur, sharpen, an edge response, by its nine weights.

use super::{Filter, Plane, Port, Reach, Written};

/// Nine weights, row by row, and how the sum becomes a sample: `(sum >> shift) + bias`, clamped to a byte.
///
/// The sum and the bias are added in 64 bits, where nine `i32 x u8` products and an `i32` cannot overflow, so an
/// extreme weight saturates to black or white and never wraps. The shift is arithmetic (it rounds toward negative
/// infinity, sign kept); a shift of 63 or more is 63.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Weights {
    pub taps: [i32; 9],
    pub shift: u32,
    pub bias: i32,
}

impl Weights {
    /// The plane unchanged.
    pub const SAME: Self = Self { taps: [0, 0, 0, 0, 1, 0, 0, 0, 0], shift: 0, bias: 0 };
    /// The mean of each cell and its eight neighbours, weighted 1-2-1 each way.
    pub const SOFT: Self = Self { taps: [1, 2, 1, 2, 4, 2, 1, 2, 1], shift: 4, bias: 0 };
}

/// The 3x3 convolution of a one-channel plane.
pub struct Convolve3;

impl Filter for Convolve3 {
    const NAME: &'static str = "convolve3";
    const REVISION: u32 = 1;
    const INPUTS: &'static [Port] = &[Port { channels: 1, reach: Reach { across: 1, down: 1 } }];
    const OUTPUT_CHANNELS: u32 = 1;
    type Params = Weights;

    fn cpu(inputs: &[Plane<'_>], output: &mut Written<'_>, weights: &Weights) {
        let [plane] = inputs else { return };
        let shift = weights.shift.min(i64::BITS - 1);
        for (down, row) in output.rows().enumerate() {
            for (across, sample) in row.iter_mut().enumerate() {
                let (x, y) = (across as i64, down as i64);
                let mut sum = 0i64; // nine products below 2^39 each: no overflow
                for (tap, weight) in weights.taps.iter().enumerate() {
                    let (dx, dy) = ((tap % 3) as i64 - 1, (tap / 3) as i64 - 1);
                    sum += i64::from(*weight) * i64::from(plane.at(x + dx, y + dy, 0));
                }
                *sample = ((sum >> shift) + i64::from(weights.bias)).clamp(0, 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::filter::{Filtered, Over};
    use crate::{Cpu, Grid, Refused};
    use continuum_blocks::{Region, TierKind};

    fn plane(grid: Grid, fill: impl Fn(usize, usize) -> u8) -> Region {
        let mut region = match Region::host(TierKind::Ram, 4096, 4096) {
            Ok(region) => region,
            Err(refused) => panic!("test: a page of host memory: {refused:?}"),
        };
        for (at, sample) in region.as_mut_slice().iter_mut().enumerate() {
            *sample = fill(at % grid.width as usize, at / grid.width as usize);
        }
        region
    }

    // what this catches: a filter whose result depends on stale parameters (a compiled-in copy, a cached step), and
    // an edge that reads a neighbour's bytes instead of the plane's own edge. One compiled filter is run twice over
    // the same plane with different weights and no rebuild: the first leaves the plane as it was, the second is the
    // 1-2-1 mean worked out by hand, edges included.
    #[test]
    fn one_compiled_filter_takes_new_weights_at_each_run() -> Result<(), Refused> {
        let grid = Grid { width: 4, height: 3 };
        let source = plane(grid, |x, y| (x * 16 + y * 64) as u8);
        let mut made = plane(grid, |_, _| 0xEE);
        let filter = Filtered::<Convolve3, Cpu>::on(&Cpu)?;
        filter.run(&Cpu, Over { inputs: &[&source], output: &mut made, grid, params: &Weights::SAME })?;
        assert_eq!(made.as_slice()[..12], source.as_slice()[..12]);
        filter.run(&Cpu, Over { inputs: &[&source], output: &mut made, grid, params: &Weights::SOFT })?;
        let at = |x: i64, y: i64| i32::from(source.as_slice()[(y.clamp(0, 2) * 4 + x.clamp(0, 3)) as usize]);
        let mean = |x: i64, y: i64| {
            let taps = [1, 2, 1, 2, 4, 2, 1, 2, 1];
            let sum: i32 = (0..9).map(|tap: i64| taps[tap as usize] * at(x + tap % 3 - 1, y + tap / 3 - 1)).sum();
            (sum >> 4) as u8
        };
        for cell in 0..12i64 {
            assert_eq!(made.as_slice()[cell as usize], mean(cell % 4, cell / 4), "cell {cell}");
        }
        assert_eq!(made.as_slice()[12], 0xEE, "nothing past the plane is written");
        Ok(())
    }

    // what this catches (Codex on #6762): a sum or a bias that wraps, turning an over-bright cell black. Extreme
    // weights and biases saturate: i32::MAX on a sample of 2 is white, i32::MIN is black, and the bias is added
    // after the shift without wrapping either way.
    #[test]
    fn extreme_weights_and_bias_saturate_and_never_wrap() -> Result<(), Refused> {
        let grid = Grid { width: 2, height: 2 };
        let source = plane(grid, |_, _| 2);
        let mut made = plane(grid, |_, _| 0x55);
        let filter = Filtered::<Convolve3, Cpu>::on(&Cpu)?;
        let centre = |tap: i32, shift: u32, bias: i32| Weights { taps: [0, 0, 0, 0, tap, 0, 0, 0, 0], shift, bias };
        let all = |tap: i32, bias: i32| Weights { taps: [tap; 9], shift: 0, bias };
        let cases = [
            (centre(i32::MAX, 0, 0), 255),
            (centre(i32::MIN, 0, 0), 0),
            (all(i32::MAX, i32::MAX), 255),
            (all(i32::MIN, i32::MIN), 0),
            (centre(1, 0, i32::MAX), 255),
            (centre(1, 0, i32::MIN), 0),
            (centre(i32::MAX, 31, 0), 1),   // 2 * (2^31 - 1) >> 31
            (centre(i32::MAX, 200, 7), 7),  // a shift past the word is the whole word: the sum is gone, the bias stays
            (centre(-1, 1, 3), 2),          // -2 >> 1 is -1 (arithmetic), plus 3
        ];
        for (weights, expected) in cases {
            filter.run(&Cpu, Over { inputs: &[&source], output: &mut made, grid, params: &weights })?;
            assert_eq!(made.as_slice()[..4], [expected; 4], "{weights:?}");
        }
        Ok(())
    }

    // what this catches: a run over regions too small for the grid reaching the device, and a wrong number of inputs.
    #[test]
    fn a_plane_its_region_cannot_hold_is_refused_before_the_device() -> Result<(), Refused> {
        let grid = Grid { width: 4, height: 3 };
        let (source, mut made) = (plane(grid, |_, _| 1), plane(grid, |_, _| 2));
        let filter = Filtered::<Convolve3, Cpu>::on(&Cpu)?;
        let vast = Grid { width: 1 << 15, height: 1 << 15 };
        assert_eq!(filter.run(&Cpu, Over { inputs: &[&source], output: &mut made, grid: vast, params: &Weights::SAME }), Err(Refused::Malformed { kernel: "convolve3" }));
        assert_eq!(filter.run(&Cpu, Over { inputs: &[], output: &mut made, grid, params: &Weights::SAME }), Err(Refused::Arity { kernel: "convolve3", binds: 1, given: 0 }));
        assert_eq!(made.as_slice()[0], 2, "a refused run writes nothing");
        Ok(())
    }
}
