//! A filter declared outside the crate: this file is its own crate, with only the public API.

use continuum_blocks::{Region, TierKind};
use continuum_pass::filter::{Filter, Filtered, Over, Plane, Port, Reach, Written};
use continuum_pass::{Cpu, Grid, Refused};

/// Where the mask is at or above `level`, the first plane; elsewhere the second.
struct Choose;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Level {
    level: u32,
}

impl Filter for Choose {
    const NAME: &'static str = "outside.choose";
    const REVISION: u32 = 1;
    const INPUTS: &'static [Port] = &[
        Port { channels: 1, reach: Reach::CELL },
        Port { channels: 1, reach: Reach::CELL },
        Port { channels: 1, reach: Reach::CELL },
    ];
    const OUTPUT_CHANNELS: u32 = 1;
    type Params = Level;

    fn cpu(inputs: &[Plane<'_>], output: &mut Written<'_>, params: &Level) {
        let [first, second, mask] = inputs else { return };
        for (down, row) in output.rows().enumerate() {
            for (across, sample) in row.iter_mut().enumerate() {
                let (x, y) = (across as i64, down as i64);
                *sample = if u32::from(mask.at(x, y, 0)) >= params.level { first.at(x, y, 0) } else { second.at(x, y, 0) };
            }
        }
    }
}

fn plane(fill: impl Fn(usize) -> u8) -> Result<Region, Box<dyn std::error::Error>> {
    let mut region = Region::host(TierKind::Ram, 4096, 4096)?;
    for (at, sample) in region.as_mut_slice().iter_mut().enumerate() {
        *sample = fill(at);
    }
    Ok(region)
}

// what this catches: the filter seam closed to other crates again, a multi-input filter handed its planes in the
// wrong port order, and a parameter change that needs a rebuild. A three-input filter declared here, with only the
// public API, runs on the CPU device; swapping its first two inputs swaps the result; a new level takes effect on
// the same compiled filter.
#[test]
fn a_filter_declared_in_another_crate_runs_with_its_inputs_in_port_order() -> Result<(), Box<dyn std::error::Error>> {
    let grid = Grid { width: 8, height: 2 };
    let (ones, twos, mask) = (plane(|_| 1)?, plane(|_| 2)?, plane(|at| (at % 8 * 32) as u8)?);
    let mut made = plane(|_| 0)?;
    let filter = Filtered::<Choose, Cpu>::on(&Cpu)?;
    filter.run(&Cpu, Over { inputs: &[&ones, &twos, &mask], output: &mut made, grid, params: &Level { level: 128 } })?;
    assert_eq!(made.as_slice()[..8], [2, 2, 2, 2, 1, 1, 1, 1]);
    filter.run(&Cpu, Over { inputs: &[&twos, &ones, &mask], output: &mut made, grid, params: &Level { level: 128 } })?;
    assert_eq!(made.as_slice()[..8], [1, 1, 1, 1, 2, 2, 2, 2]);
    filter.run(&Cpu, Over { inputs: &[&ones, &twos, &mask], output: &mut made, grid, params: &Level { level: 64 } })?;
    assert_eq!(made.as_slice()[..8], [2, 2, 1, 1, 1, 1, 1, 1]);
    assert!(matches!(filter.run(&Cpu, Over { inputs: &[&ones, &twos], output: &mut made, grid, params: &Level { level: 0 } }), Err(Refused::Arity { given: 2, .. })));
    Ok(())
}
