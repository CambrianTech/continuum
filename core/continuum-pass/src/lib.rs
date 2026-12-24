//! A compute pass over blocks where their bytes already lie.
//!
//! A block's forms are made from one another (UNIFIED-PAGING.md, "Every block carries its life": a consumer
//! declares "how each form is made from the one it was born in"). Anything larger than a short array is made
//! on the device that will read it, by pointer: a pass reads and writes regions in place, and no byte crosses
//! to another representation on the way (CONTINUUM-ENGINE.md section 2.1).
//!
//! The logic is here once:
//! - [`Kernel`]: what a kernel is apart from any device: its name, what it does with each region it binds,
//!   its parameters.
//! - [`Device`]: what a device adapter provides: compile a kernel once, run steps over regions as one
//!   submission. Adapters: [`cpu`] (any node, and the reference every other adapter is checked against) and
//!   [`metal`] (Apple GPUs, behind the `metal` feature a node with one enables).
//! - [`Pass`]: a kernel compiled for a device. It makes [`Step`]s; a [`Device`] runs several as one submission,
//!   so a form made in two kernels costs one round trip.
//!
//! A new kernel is its parameters, its binds, and one [`On`] line per device beside that device's source. A new
//! device is one adapter module holding its calls. Kernels: [`fit`].

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

pub mod cpu;
pub mod fit;
pub mod resample;

#[cfg(feature = "metal")]
pub mod metal;

use std::marker::PhantomData;
use std::time::Duration;

use continuum_blocks::Region;

pub use cpu::Cpu;
#[cfg(feature = "metal")]
pub use metal::Metal;

/// What a kernel does with a region it binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// A kernel, apart from any device.
pub trait Kernel: 'static {
    /// Its entry point's name in every device's source.
    const NAME: &'static str;
    /// What it does with each region it binds, in binding order. Its parameters bind after the last.
    const BINDS: &'static [Access];
    /// Its parameters, passed as their own bytes.
    type Params: bytemuck::Pod;
}

/// A kernel's source for device `D`: the one line a kernel adds per device.
pub trait On<D: Device>: Kernel {
    const SOURCE: D::Source;
}

/// The grid a kernel runs over: one invocation per cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    pub width: u32,
    pub height: u32,
}

/// What one submission cost, measured where it ran.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ran {
    /// From the first call to the device until its work completed.
    pub took: Duration,
}

/// Why a pass did not compile or run. Each is a defect in the caller's regions or in the kernel, never a
/// condition to retry or to route around on another device.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum Refused {
    #[error("this node has no device of this kind")]
    NoDevice,
    #[error("kernel {kernel} did not compile for this device: {why}")]
    Compile { kernel: &'static str, why: String },
    #[error("kernel {kernel} binds {binds} regions and was given {given}")]
    Arity { kernel: &'static str, binds: usize, given: usize },
    #[error("kernel {kernel} writes its bind {bind}, which was given a region held only to read")]
    WritesShared { kernel: &'static str, bind: usize },
    #[error("kernel {kernel} binds a region it writes a second time, as its bind {bind}")]
    Aliased { kernel: &'static str, bind: usize },
    #[error("kernel {kernel} was handed parameters or tables that are not its own")]
    Malformed { kernel: &'static str },
    #[error("a step names {slot:?}, which this submission does not hold")]
    NoSuchSlot { slot: Slot },
    #[error("a region the device cannot address in place: {0:?}")]
    NotAddressable(NotAddressable),
    #[error("an empty grid")]
    EmptyGrid,
    #[error("the device failed the submission")]
    Failed,
}

/// Why a device cannot view a region where it lies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotAddressable {
    /// It does not start on a page boundary.
    Unaligned,
    /// It is not a whole number of pages long.
    PartialPage,
    /// The host would not say what its page is.
    PageUnknown,
}

/// The regions one submission works on: those only read, which other readers may share meanwhile, and those
/// held alone because a step writes them.
pub struct Scope<'a> {
    pub shared: &'a [&'a Region],
    pub held: &'a [&'a mut Region],
}

/// One of a submission's regions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Shared(usize),
    Held(usize),
}

impl Scope<'_> {
    /// The region `slot` names.
    pub fn region(&self, slot: Slot) -> Result<&Region, Refused> {
        let found = match slot {
            Slot::Shared(at) => self.shared.get(at).copied(),
            Slot::Held(at) => self.held.get(at).map(|held| &**held),
        };
        found.ok_or(Refused::NoSuchSlot { slot })
    }
}

/// What a device adapter provides. Only calls: no kernel logic, no decisions.
pub trait Device: Sized {
    /// What a kernel's source is on this device (shader text, a function).
    type Source: Copy;
    /// A kernel compiled for this device.
    type Compiled;

    fn compile(&self, name: &'static str, source: Self::Source) -> Result<Self::Compiled, Refused>;

    /// Run `steps` in order as one submission over `scope`'s regions, where they lie. Returns when the
    /// device's work has completed, so every written region holds its result.
    fn run(&self, scope: &Scope<'_>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused>;
}

/// One kernel run inside a submission: the kernel, the regions it binds in order, its parameters, its grid.
/// Made only by [`Pass::step`], which checks it: an adapter may rely on a written slot being held and bound once.
pub struct Step<'a, D: Device> {
    pub(crate) compiled: &'a D::Compiled,
    pub(crate) binds: &'static [Access],
    pub(crate) slots: &'a [Slot],
    pub(crate) params: &'a [u8],
    pub(crate) grid: Grid,
}

/// A kernel compiled for a device: made once, run for every block.
pub struct Pass<K: Kernel, D: Device> {
    compiled: D::Compiled,
    kernel: PhantomData<K>,
}

impl<K: On<D>, D: Device> Pass<K, D> {
    pub fn compile(device: &D) -> Result<Self, Refused> {
        Ok(Self { compiled: device.compile(K::NAME, K::SOURCE)?, kernel: PhantomData })
    }
}

impl<K: Kernel, D: Device> Pass<K, D> {
    /// This kernel over `grid`, binding `slots` in order. Refused here, before any device is called, when the
    /// slots do not fit what the kernel declares.
    pub fn step<'a>(&'a self, slots: &'a [Slot], params: &'a K::Params, grid: Grid) -> Result<Step<'a, D>, Refused> {
        if grid.width == 0 || grid.height == 0 {
            return Err(Refused::EmptyGrid);
        }
        if slots.len() != K::BINDS.len() {
            return Err(Refused::Arity { kernel: K::NAME, binds: K::BINDS.len(), given: slots.len() });
        }
        let writes_shared = |(bind, (access, slot)): (usize, (&Access, &Slot))| match (access, slot) {
            (Access::Write, Slot::Shared(_)) => Some(bind),
            _ => None,
        };
        if let Some(bind) = K::BINDS.iter().zip(slots).enumerate().find_map(writes_shared) {
            return Err(Refused::WritesShared { kernel: K::NAME, bind });
        }
        // a written region bound a second time would be read or written while it is being written
        let aliased = |bind: usize| {
            let twice = slots.iter().enumerate().any(|(other, slot)| other != bind && *slot == slots[bind]);
            (K::BINDS[bind] == Access::Write && twice).then_some(bind)
        };
        match (0..slots.len()).find_map(aliased) {
            Some(bind) => Err(Refused::Aliased { kernel: K::NAME, bind }),
            None => Ok(Step { compiled: &self.compiled, binds: K::BINDS, slots, params: bytemuck::bytes_of(params), grid }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::{Across, FitParams};
    use bytemuck::Zeroable;

    const GRID: Grid = Grid { width: 4, height: 4 };

    fn across() -> Pass<Across, Cpu> {
        match Pass::compile(&Cpu) {
            Ok(pass) => pass,
            Err(refused) => panic!("test: the kernel did not compile: {refused}"),
        }
    }

    // what this catches: a kernel writing a region other readers share at that moment. They would read it half
    // written, and on the CPU adapter it would be two live views of the same bytes.
    #[test]
    fn a_step_never_writes_a_region_held_only_to_read() {
        let (pass, params) = (across(), FitParams::zeroed());
        let refused = pass.step(&[Slot::Shared(0), Slot::Shared(1), Slot::Shared(2)], &params, GRID).err();
        assert_eq!(refused, Some(Refused::WritesShared { kernel: "fit_across", bind: 2 }));
    }

    // what this catches: one region bound as a kernel's input and its output, which no device defines the
    // result of.
    #[test]
    fn a_step_never_binds_a_region_it_writes_twice() {
        let (pass, params) = (across(), FitParams::zeroed());
        let refused = pass.step(&[Slot::Held(0), Slot::Shared(0), Slot::Held(0)], &params, GRID).err();
        assert_eq!(refused, Some(Refused::Aliased { kernel: "fit_across", bind: 2 }));
    }

    // what this catches: a kernel run with fewer regions than it indexes, or over no cells, reaching a device.
    #[test]
    fn a_step_binds_exactly_what_its_kernel_declares_over_a_real_grid() {
        let (pass, params) = (across(), FitParams::zeroed());
        let short = pass.step(&[Slot::Shared(0), Slot::Held(0)], &params, GRID).err();
        assert_eq!(short, Some(Refused::Arity { kernel: "fit_across", binds: 3, given: 2 }));
        let empty = pass.step(&[Slot::Shared(0), Slot::Shared(1), Slot::Held(0)], &params, Grid { width: 0, height: 4 }).err();
        assert_eq!(empty, Some(Refused::EmptyGrid));
    }

    // what this catches: a step naming a region its submission was never given must be refused by name, not
    // run over whatever lies at that index.
    #[test]
    fn a_slot_the_submission_does_not_hold_is_refused() {
        let scope = Scope { shared: &[], held: &[] };
        assert_eq!(scope.region(Slot::Held(1)).err(), Some(Refused::NoSuchSlot { slot: Slot::Held(1) }));
    }
}
