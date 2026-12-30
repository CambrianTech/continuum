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
//! - `Pass`: a kernel compiled for a device. It makes [`Step`]s; a [`Device`] runs several as one submission,
//!   so a form made in two kernels costs one round trip.
//!
//! A new kernel is its parameters, its binds, one [`On`] line per device beside that device's source, and the
//! entry that proves its regions. A new device is one adapter module holding its calls. Both are modules of this
//! crate and of no other: a device indexes its buffers by a kernel's parameters, so a step is made only here
//! ([`Step`]), behind an entry that has proven the regions hold everything those parameters reach
//! ([`fit::Fit::run`]). Kernels: [`fit`].
//!
//! A [`filter::Filter`] is the open half: any crate declares one, because its CPU body is safe Rust over planes
//! one checked entry has proven ([`filter::Filtered::run`]). Filters: [`filter::convolve`].
//!
//! A capture planned by `frame-graph` is run on these devices by `continuum-frame-exec`, one queued submission per
//! capture ([`fit::Fit::queue`] carries every view of the frame).

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

mod registration;
#[cfg(test)]
mod registration_tests;
pub use registration::{Addressed, Coefficients, OpeningOwner, Registers, Writable};
pub mod cpu;
pub mod filter;
pub mod fit;
pub mod luma;
pub mod queued;
mod read;
pub mod resample;

#[cfg(feature = "metal")]
pub mod metal;

use std::marker::PhantomData;
use std::time::Duration;

use continuum_blocks::Region;

pub use cpu::Cpu;
pub use queued::{Hold, Kept, Lands, Queues};
pub use read::{Read, View};
#[cfg(feature = "metal")]
pub use metal::Metal;

/// What a kernel does with a region it binds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

mod sealed {
    /// Declared in this crate: see [`Kernel`](super::Kernel).
    pub trait Sealed {}
}
pub(crate) use sealed::Sealed;

/// A kernel, apart from any device.
///
/// Declared only in this crate: what a kernel says of its binds is what every device's source must do, and its
/// parameters are what a device indexes its buffers by. Each device checks the first where it can tell (the
/// CPU's compiler by the slices a function is handed, Metal by what the compiled function says of each buffer),
/// and the second is proven by the kernel's own entry, so neither is left to a caller.
/// ```compile_fail
/// # use continuum_pass::{Access, Kernel};
/// struct Mine;
/// impl Kernel for Mine { // not this crate's to declare
///     const NAME: &'static str = "mine";
///     const BINDS: &'static [Access] = &[Access::Write];
///     const GRID: bool = false;
///     type Params = u32;
/// }
/// ```
pub trait Kernel: Sealed + 'static {
    /// Its entry point's name in every device's source.
    const NAME: &'static str;
    /// What it does with each region it binds, in binding order. Its parameters bind after the last.
    const BINDS: &'static [Access];
    /// Whether its source is handed the grid it runs over, bound after its parameters as two `u32`, width then
    /// height. That is the extent the kernel is run over (one invocation a cell), never a region's stride or the
    /// size of a source: a kernel that reads something of another size is told so in its own parameters. A device
    /// binds the grid only for a kernel that says so here, and holds the kernel's source to it.
    const GRID: bool;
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
    #[error("the registration handle type differs from the one bound to this device")]
    RegistrationType,
    #[error("this node has no device of this kind")]
    NoDevice,
    /// The device has memory of its own (a discrete GPU): a region cannot be viewed there where it lies, and
    /// reaching it is a transfer, which is another adapter's work (UNIFIED-PAGING.md, the dedicated tier).
    #[error("this node's device has its own memory: a region is not viewed there where it lies")]
    NotUnified,
    #[error("kernel {kernel} did not compile for this device: {why}")]
    Compile { kernel: &'static str, why: String },
    /// The device's source reads a bind the kernel says it writes, writes one it says it reads, or binds a
    /// buffer the kernel does not declare.
    #[error("kernel {kernel}'s source for this device does not treat buffer {buffer} as the kernel declares")]
    BindsDiffer { kernel: &'static str, buffer: usize },
    /// The device's source takes something a kernel here never binds (a texture, a sampler): nothing would be
    /// set there, so what it read would be whatever the encoder last held.
    #[error("kernel {kernel}'s source for this device takes argument {name}, which is not a buffer")]
    NotABuffer { kernel: &'static str, name: String },
    #[error("kernel {kernel} binds {binds} regions and was given {given}")]
    Arity { kernel: &'static str, binds: usize, given: usize },
    #[error("kernel {kernel} writes its bind {bind}, which was given a region held only to read")]
    WritesShared { kernel: &'static str, bind: usize },
    #[error("kernel {kernel} reads its bind {bind}, which was given a range lent only to be written")]
    ReadsLent { kernel: &'static str, bind: usize },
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
    /// The node's one grant owner had no room for a submission's own memory: what was asked, and where.
    #[error("no room for {bytes} bytes of a submission's memory on {tier:?}")]
    NoRoom { bytes: usize, tier: continuum_blocks::TierKind },
}

impl From<continuum_blocks::RegionRefusal> for Refused {
    fn from(refused: continuum_blocks::RegionRefusal) -> Self {
        match refused {
            continuum_blocks::RegionRefusal::NoRoom { bytes, tier } => Self::NoRoom { bytes, tier },
            _ => Self::Failed,
        }
    }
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
    /// A lent range reaches past the buffer it was lent from.
    PastItsBuffer,
    /// A view names a range that is not inside the mapping it was made over.
    PastItsMapping,
    /// A lent range starts or ends inside one of the words a kernel addresses it by.
    SplitsAWord,
    /// A lent buffer, or the queue its owner reads it on, belongs to another device than this adapter's.
    AnothersDevice,
}

/// The regions one submission works on: those only read, which other submissions may read meanwhile, and those
/// held alone because a step writes them.
///
/// The hold is the borrow checker's, not a rule callers keep: `held` is an exclusive slice of exclusive
/// regions and [`Device::run`] borrows the scope exclusively until the device's work has completed. So two
/// submissions cannot hold one output, and no reader keeps a written region's bytes across the write
/// (Codex on #6553). Each refusal below is the compiler's; the block after it is the same code made legal.
///
/// Two submissions over one output:
/// ```compile_fail
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut out = Region::host(TierKind::Ram, 4096, 4096)?;
/// let mut first = Scope { shared: &[], held: &mut [(&mut out).into()], lent: &mut [] };
/// let mut second = Scope { shared: &[], held: &mut [(&mut out).into()], lent: &mut [] }; // `out` is already held alone
/// Cpu.run(&mut first, &[])?;
/// Cpu.run(&mut second, &[])?;
/// # Ok(()) }
/// ```
/// ```
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let (mut out, mut other) = (Region::host(TierKind::Ram, 4096, 4096)?, Region::host(TierKind::Ram, 4096, 4096)?);
/// let mut first = Scope { shared: &[], held: &mut [(&mut out).into()], lent: &mut [] };
/// let mut second = Scope { shared: &[], held: &mut [(&mut other).into()], lent: &mut [] };
/// Cpu.run(&mut first, &[])?;
/// Cpu.run(&mut second, &[])?;
/// # Ok(()) }
/// ```
///
/// A slice of a written region kept across the write:
/// ```compile_fail
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope, Slot};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut out = Region::host(TierKind::Ram, 4096, 4096)?;
/// let mut scope = Scope { shared: &[], held: &mut [(&mut out).into()], lent: &mut [] };
/// let before = scope.region(Slot::Held(0))?.as_slice();
/// Cpu.run(&mut scope, &[])?; // the scope is borrowed alone here, and `before` still reads it
/// assert_eq!(before[0], 0);
/// # Ok(()) }
/// ```
/// ```
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope, Slot};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut out = Region::host(TierKind::Ram, 4096, 4096)?;
/// let mut scope = Scope { shared: &[], held: &mut [(&mut out).into()], lent: &mut [] };
/// Cpu.run(&mut scope, &[])?;
/// let after = scope.region(Slot::Held(0))?.as_slice(); // read once the work has completed
/// assert_eq!(after[0], 0);
/// # Ok(()) }
/// ```
///
/// What stays shared: one source read by two submissions at once, each holding its own output.
/// ```
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let source = Region::host(TierKind::Ram, 4096, 4096)?;
/// let (mut left, mut right) = (Region::host(TierKind::Ram, 4096, 4096)?, Region::host(TierKind::Ram, 4096, 4096)?);
/// let ran = std::thread::scope(|threads| {
///     let first = threads.spawn(|| Cpu.run(&mut Scope { shared: &[(&source).into()], held: &mut [(&mut left).into()], lent: &mut [] }, &[]));
///     let second = threads.spawn(|| Cpu.run(&mut Scope { shared: &[(&source).into()], held: &mut [(&mut right).into()], lent: &mut [] }, &[]));
///     (first.join(), second.join())
/// });
/// assert!(matches!(ran, (Ok(Ok(_)), Ok(Ok(_)))));
/// # Ok(()) }
/// ```
///
/// A region both read by others and held alone in one submission:
/// ```compile_fail
/// # use continuum_blocks::{Region, TierKind};
/// # use continuum_pass::{Cpu, Device, Scope};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let mut out = Region::host(TierKind::Ram, 4096, 4096)?;
/// let mut scope = Scope { shared: &[(&out).into()], held: &mut [(&mut out).into()], lent: &mut [] };
/// Cpu.run(&mut scope, &[])?;
/// # Ok(()) }
/// ```
///
/// What is lent: a range of the device's own memory that another owner holds (an engine's graph input), written
/// where it lies and never viewed as a region. It is lent for this submission alone, by the same exclusive
/// borrow, and a step only writes it ([`Refused::ReadsLent`]): nothing here reads back what its owner will.
pub struct Scope<'a, 'lent, D: Device> {
    pub shared: &'a [Read<'a>],
    pub held: &'a mut [Writable<'a>],
    pub lent: &'a mut [D::Lent<'lent>],
}

/// One of a submission's regions, or one of the ranges lent to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Shared(usize),
    Held(usize),
    Lent(usize),
}

impl<D: Device> Scope<'_, '_, D> {
    /// The region `slot` names. A lent range is no region: it is its owner's to read. Nor is a view: it is one
    /// holder's range of a mapping, and only a kernel reads it.
    pub fn region(&self, slot: Slot) -> Result<&Region, Refused> {
        let found = match slot {
            Slot::Shared(at) => match self.shared.get(at) {
                Some(Read::Region(region)) => Some(*region),
                Some(Read::Tables(plan)) => Some(plan.table_region()),
                Some(Read::View(_)) | None => None,
            },
            Slot::Held(at) => self.held.get(at).map(|held| &**held),
            Slot::Lent(_) => None,
        };
        found.ok_or(Refused::NoSuchSlot { slot })
    }
}

/// What a device adapter provides. Only calls: no kernel logic, no decisions.
pub trait Device: Sized + 'static {
    /// What a kernel's source is on this device (shader text, a function).
    type Source: Copy;
    /// A kernel compiled for this device.
    type Compiled;
    /// A range of this device's memory lent to one submission to write: the CPU's is the bytes, a GPU's is its
    /// buffer, an offset and a length.
    type Lent<'a>;

    /// How many bytes `lent` holds, so a kernel's entry proves what its parameters reach before any call.
    fn lent_len(lent: &Self::Lent<'_>) -> usize;

    /// `K` compiled for this device. Refused where the device can tell that `K`'s source does not treat a
    /// bind as `K` declares ([`Refused::BindsDiffer`]).
    fn compile<K: On<Self>>(&self) -> Result<Self::Compiled, Refused>;

    /// Run `steps` in order as one submission over `scope`'s regions, where they lie. Returns when the
    /// device's work has completed, so every written region holds its result. The scope is borrowed alone
    /// for all of that: a device that returned before its work completed would have to take the held regions
    /// with it and give them back on completion, never return while it still writes them.
    fn run(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused>;
}

/// One kernel run inside a submission: the kernel, the regions it binds in order, its parameters, its grid.
///
/// Made only inside this crate, by `Pass::step`, which checks its slots: an adapter may rely on a written slot
/// being held and bound once. Its parameters are not checked there, and a device trusts them (Metal indexes
/// its buffers by them), so nothing outside the crate can make one (Codex on #6559). Each refusal below is the
/// compiler's; the block after them is the way in, a kernel's own entry, which proves each frame it is given
/// ([`fit::Fit::run`]).
///
/// A step from a compiled kernel:
/// ```compile_fail
/// # use continuum_pass::fit::{Across, FitParams};
/// # use continuum_pass::{Cpu, Grid, Slot};
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let pass = continuum_pass::Pass::<Across, Cpu>::compile(&Cpu)?; // `Pass` is the crate's own
/// let params: FitParams = bytemuck::Zeroable::zeroed();
/// let step = pass.step(&[Slot::Shared(0), Slot::Shared(1), Slot::Held(0)], &params, Grid { width: 4, height: 4 })?;
/// # Ok(()) }
/// ```
/// A step written out:
/// ```compile_fail
/// # use continuum_pass::{Cpu, Device, Grid, Step};
/// fn forged<'a>(compiled: &'a <Cpu as Device>::Compiled, params: &'a [u8]) -> Step<'a, Cpu> {
///     Step { kernel: "fit_across", compiled, binds: &[], slots: &[], params, grid: Grid { width: 4, height: 4 } } // its fields are the crate's
/// }
/// ```
/// ```
/// # use continuum_pass::fit::Fits;
/// # use continuum_pass::Cpu;
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let fit = Cpu.fit()?; // the fit's kernels: `Fit::run` makes their steps once it has proven a frame
/// # let _ = fit;
/// # Ok(()) }
/// ```
pub struct Step<'a, D: Device> {
    pub(crate) kernel: &'static str,
    pub(crate) compiled: &'a D::Compiled,
    pub(crate) binds: &'static [Access],
    pub(crate) slots: &'a [Slot],
    pub(crate) params: &'a [u8],
    pub(crate) grid: Grid,
    /// Whether the kernel's source is handed `grid` after its parameters ([`Kernel::GRID`]).
    pub(crate) told_grid: bool,
}

// A step borrows everything it names, so a copy of one names the same kernel over the same slots: several fits'
// steps are gathered into one submission by copying them (`fit::queued`). Written out because `D` itself is no value.
impl<D: Device> Clone for Step<'_, D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<D: Device> Copy for Step<'_, D> {}

/// A kernel compiled for a device: made once, run for every block. The crate's own: see [`Step`].
pub(crate) struct Pass<K: Kernel, D: Device> {
    compiled: D::Compiled,
    kernel: PhantomData<K>,
}

impl<K: On<D>, D: Device> Pass<K, D> {
    pub(crate) fn compile(device: &D) -> Result<Self, Refused> {
        Ok(Self { compiled: device.compile::<K>()?, kernel: PhantomData })
    }
}

impl<K: Kernel, D: Device> Pass<K, D> {
    /// This kernel over `grid`, binding `slots` in order. Refused here, before any device is called, when the
    /// slots do not fit what the kernel declares. What `params` reach in each region is the caller's to have
    /// proven: a kernel's module calls this from an entry that has.
    pub(crate) fn step<'a>(&'a self, slots: &'a [Slot], params: &'a K::Params, grid: Grid) -> Result<Step<'a, D>, Refused> {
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
        let reads_lent = |(bind, (access, slot)): (usize, (&Access, &Slot))| match (access, slot) {
            (Access::Read, Slot::Lent(_)) => Some(bind),
            _ => None,
        };
        if let Some(bind) = K::BINDS.iter().zip(slots).enumerate().find_map(reads_lent) {
            return Err(Refused::ReadsLent { kernel: K::NAME, bind });
        }
        // a written region bound a second time would be read or written while it is being written
        let aliased = |bind: usize| {
            let twice = slots.iter().enumerate().any(|(other, slot)| other != bind && *slot == slots[bind]);
            (K::BINDS[bind] == Access::Write && twice).then_some(bind)
        };
        match (0..slots.len()).find_map(aliased) {
            Some(bind) => Err(Refused::Aliased { kernel: K::NAME, bind }),
            None => Ok(Step { kernel: K::NAME, compiled: &self.compiled, binds: K::BINDS, slots, params: bytemuck::bytes_of(params), grid, told_grid: K::GRID }),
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

    // what this catches: a kernel reading a range it was lent to write. Its owner (an engine's graph) has not
    // written it, and a device adapter would hand the kernel bytes nobody made.
    #[test]
    fn a_step_never_reads_a_range_lent_to_be_written() {
        let (pass, params) = (across(), FitParams::zeroed());
        let refused = pass.step(&[Slot::Lent(0), Slot::Shared(0), Slot::Held(0)], &params, GRID).err();
        assert_eq!(refused, Some(Refused::ReadsLent { kernel: "fit_across", bind: 0 }));
        assert!(pass.step(&[Slot::Shared(0), Slot::Shared(1), Slot::Lent(0)], &params, GRID).is_ok());
    }

    // what this catches: a step naming a region its submission was never given must be refused by name, not
    // run over whatever lies at that index.
    #[test]
    fn a_slot_the_submission_does_not_hold_is_refused() {
        let scope: Scope<'_, '_, Cpu> = Scope { shared: &[], held: &mut [], lent: &mut [] };
        assert_eq!(scope.region(Slot::Held(1)).err(), Some(Refused::NoSuchSlot { slot: Slot::Held(1) }));
    }
}
