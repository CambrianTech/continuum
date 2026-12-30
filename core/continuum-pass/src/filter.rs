//! A filter anyone may declare: named, revisioned, with typed ports and plain parameters, run where its planes lie.
//!
//! A [`Kernel`](crate::Kernel) is this crate's alone, because a device indexes its buffers by a kernel's
//! parameters and nothing checks that source. A [`Filter`] is open to any crate because its CPU body cannot
//! reach past what it is handed: it is safe Rust over planes whose sizes [`Filtered::run`] has proven against the
//! regions, and a read off a plane's edge is the edge ([`Plane::at`]). So the seal is on what is proven, not on
//! who may declare: one checked entry makes the step for every filter.
//!
//! A filter's CPU body is required and is its reference; a device source for one (Metal, CUDA) is that device's
//! trusted registration and is not here yet. Parameters are passed at each run, so changing them rebuilds and
//! recompiles nothing.
//!
//! Filters here: [`convolve`]. One declared outside this crate: `tests/outside_filter.rs`.

use std::marker::PhantomData;

use continuum_blocks::Region;

use crate::cpu::Bound;
use crate::{Access, Cpu, Device, Grid, Kernel, On, Pass, Ran, Read, Refused, Scope, Sealed, Slot, Writable};

pub mod convolve;

/// How far from its own cell a filter reads one input, in cells: what a tiled source must overlap by.
///
/// A declaration, not a fence: [`Plane::at`] keeps every read on the plane, never within the reach, so a filter
/// that reads further than it declares is still memory-safe and is simply wrong at a tile seam. A caller that
/// tiles filters it does not trust must check their results against the untiled run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reach {
    pub across: u32,
    pub down: u32,
}

impl Reach {
    /// A filter that reads only the cell it writes.
    pub const CELL: Self = Self { across: 0, down: 0 };
}

/// One input of a filter: a dense plane of bytes, `channels` to a cell, the size of the grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Port {
    pub channels: u32,
    pub reach: Reach,
}

/// One input plane as a filter reads it: `channels` bytes to a cell, rows one after another.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    bytes: &'a [u8],
    grid: Grid,
    channels: usize,
}

impl Plane<'_> {
    pub fn grid(&self) -> Grid {
        self.grid
    }

    /// The sample at a cell. A cell off the plane reads the nearest cell on it, and a channel the plane does not
    /// have reads its last: a filter's reach never leaves the plane it was handed.
    #[inline]
    pub fn at(&self, across: i64, down: i64, channel: usize) -> u8 {
        let within = |at: i64, cells: u32| at.clamp(0, i64::from(cells) - 1) as usize;
        let cell = within(down, self.grid.height) * self.grid.width as usize + within(across, self.grid.width);
        let sample = cell * self.channels + channel.min(self.channels - 1);
        self.bytes[sample] // inside: the entry proved the plane holds every cell, and the cell and channel are clamped
    }
}

/// The plane a filter writes: every cell, once.
pub struct Written<'a> {
    bytes: &'a mut [u8],
    grid: Grid,
    channels: usize,
}

impl Written<'_> {
    pub fn grid(&self) -> Grid {
        self.grid
    }

    /// Each row's samples, top to bottom, to be written in place.
    pub fn rows(&mut self) -> impl Iterator<Item = &mut [u8]> {
        self.bytes.chunks_exact_mut(self.grid.width as usize * self.channels)
    }
}

/// A filter, apart from any device and any graph.
pub trait Filter: 'static {
    /// Its stable name: with [`REVISION`](Self::REVISION), what a registry resolves and a cache keys by.
    const NAME: &'static str;
    /// Raised whenever the same parameters would make different bytes.
    const REVISION: u32;
    /// Its inputs, in port order.
    const INPUTS: &'static [Port];
    /// How many bytes it writes to a cell.
    const OUTPUT_CHANNELS: u32;
    /// Its parameters, as their own bytes: changed between runs without a rebuild.
    type Params: bytemuck::Pod;

    /// The reference: write every cell of `output` from `inputs` (in port order, each the grid's size).
    fn cpu(inputs: &[Plane<'_>], output: &mut Written<'_>, params: &Self::Params);
}

/// The most inputs a filter may declare.
pub const INPUTS_MOST: usize = BINDS_ALL.len() - 1;
const BINDS_ALL: [Access; 9] = [Access::Read, Access::Read, Access::Read, Access::Read, Access::Read, Access::Read, Access::Read, Access::Read, Access::Write];

/// A filter's CPU body as this crate's kernel: its inputs read, then its output written.
struct Body<F>(PhantomData<F>);

impl<F: Filter> Sealed for Body<F> {}

impl<F: Filter> Kernel for Body<F> {
    const NAME: &'static str = F::NAME;
    const BINDS: &'static [Access] = BINDS_ALL.split_at(INPUTS_MOST - F::INPUTS.len()).1; // more inputs than INPUTS_MOST does not compile
    type Params = F::Params;
}

impl<F: Filter> On<Cpu> for Body<F> {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = body::<F>;
}

/// Bytes a plane of `channels` over `grid` holds, when that can be said.
fn plane_bytes(grid: Grid, channels: u32) -> Option<usize> {
    (grid.width as usize).checked_mul(grid.height as usize)?.checked_mul(channels as usize)
}

/// `bytes` as one port's plane over `grid`, when they hold all of it.
fn plane<'a>(grid: Grid, port: &Port, bytes: &'a [u8]) -> Option<Plane<'a>> {
    let len = plane_bytes(grid, port.channels).filter(|len| port.channels > 0 && *len <= bytes.len())?;
    Some(Plane { bytes: &bytes[..len], grid, channels: port.channels as usize })
}

fn body<F: Filter>(bound: Bound<'_>) -> Result<(), Refused> {
    let malformed = Refused::Malformed { kernel: F::NAME };
    if bound.reads.len() != F::INPUTS.len() {
        return Err(malformed);
    }
    let mut inputs = [Plane { bytes: &[], grid: bound.grid, channels: 1 }; INPUTS_MOST];
    for (slot, read) in inputs.iter_mut().zip(F::INPUTS.iter().zip(bound.reads)) {
        *slot = plane(bound.grid, read.0, read.1).ok_or(Refused::Malformed { kernel: F::NAME })?;
    }
    let [out] = bound.writes else { return Err(malformed) };
    let len = plane_bytes(bound.grid, F::OUTPUT_CHANNELS).filter(|len| F::OUTPUT_CHANNELS > 0 && *len <= out.len()).ok_or(Refused::Malformed { kernel: F::NAME })?;
    let params: F::Params = bytemuck::try_pod_read_unaligned(bound.params).map_err(|_| Refused::Malformed { kernel: F::NAME })?;
    let mut output = Written { bytes: &mut out[..len], grid: bound.grid, channels: F::OUTPUT_CHANNELS as usize };
    F::cpu(&inputs[..F::INPUTS.len()], &mut output, &params);
    Ok(())
}

/// One run of a filter: its inputs in port order, each read where it lies; the region written in place; the grid
/// every plane has; and the parameters for this run.
pub struct Over<'a, P> {
    pub inputs: &'a [&'a Region],
    pub output: &'a mut Region,
    pub grid: Grid,
    pub params: &'a P,
}

/// A filter compiled for a device: made once, run for every capture with whatever parameters it is then given.
pub struct Filtered<F: Filter, D: Device> {
    pass: Pass<Body<F>, D>,
}

impl<F: Filter> Filtered<F, Cpu> {
    pub fn on(device: &Cpu) -> Result<Self, Refused> {
        Ok(Self { pass: Pass::compile(device)? })
    }
}

impl<F: Filter, D: Device> Filtered<F, D> {
    /// Run the filter once. Refused before the device is called unless every region holds its whole plane.
    pub fn run(&self, device: &D, over: Over<'_, F::Params>) -> Result<Ran, Refused> {
        let Over { inputs, output, grid, params } = over;
        if inputs.len() != F::INPUTS.len() {
            return Err(Refused::Arity { kernel: F::NAME, binds: F::INPUTS.len(), given: inputs.len() });
        }
        let holds = |region: &Region, channels: u32| plane_bytes(grid, channels).is_some_and(|len| channels > 0 && len <= region.len());
        if !F::INPUTS.iter().zip(inputs).all(|(port, region)| holds(region, port.channels)) || !holds(output, F::OUTPUT_CHANNELS) {
            return Err(Refused::Malformed { kernel: F::NAME });
        }
        // Both lists are bounded by `INPUTS_MOST`, so they live on the stack: nothing is allocated per run. Slots
        // past the last input name the output, which is the one after them.
        let ordered: [Slot; INPUTS_MOST + 1] = std::array::from_fn(|at| if at < inputs.len() { Slot::Shared(at) } else { Slot::Held(0) });
        let ordered = &ordered[..=inputs.len()];
        let reads: [Option<Read<'_>>; INPUTS_MOST] = std::array::from_fn(|at| inputs.get(at).map(|region| Read::from(*region)));
        let Some(filler) = reads[0] else {
            let step = self.pass.step(ordered, params, grid)?;
            return device.run(&mut Scope { shared: &[], held: &mut [Writable::from(output)], lent: &mut [] }, &[step]);
        };
        let shared = reads.map(|read| match read {
            Some(read) => read,
            None => filler, // past the last input: never bound, the slice below ends before it
        });
        let shared = &shared[..inputs.len()];
        let step = self.pass.step(ordered, params, grid)?;
        let mut held = [Writable::from(output)];
        device.run(&mut Scope { shared, held: &mut held, lent: &mut [] }, &[step])
    }
}
