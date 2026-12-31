//! Apple's GPU as a device: only its calls.
//!
//! A region is viewed where it lies (`newBufferWithBytesNoCopy`): on unified memory the bytes the CPU wrote
//! are the bytes the kernel reads, and what the kernel writes is there for the next reader with no readback.
//! A kernel's regions bind as buffers in its binding order and its parameters after the last. What a compiled
//! function says of each buffer is checked against the kernel's binds when it compiles, so a source cannot
//! write a region a submission only shares.

use std::ptr::NonNull;
use std::time::Instant;

use metal::{
    Buffer, CommandBufferRef, CommandQueue, CompileOptions, ComputePipelineDescriptor, ComputePipelineReflectionRef, ComputePipelineState, MTLArgumentAccess, MTLCommandBufferStatus,
    MTLPipelineOption, MTLResourceOptions, MTLSize,
};

use crate::{Access, Device, Lands, NotAddressable, On, Queues, Ran, Read, Refused, Scope, Slot, Step, Writable};

mod filter;
mod fit;
mod registered;

use registered::Bound;

/// The system's default Metal device, where its memory is the host's, and one queue on it.
pub struct Metal {
    device: metal::Device,
    queue: CommandQueue,
    page: usize,
    /// The buffers it has wrapped over host memory: what a kept registration saves is counted here.
    wraps: std::sync::atomic::AtomicU64,
}

impl Metal {
    /// Refused by name on a device with memory of its own (an Intel Mac's discrete GPU, which is also its
    /// default device): `newBufferWithBytesNoCopy` is the bytes themselves only on unified memory (Cormac on #6553).
    pub fn system() -> Result<Self, Refused> {
        let device = metal::Device::system_default().ok_or(Refused::NoDevice)?;
        if !device.has_unified_memory() {
            return Err(Refused::NotUnified);
        }
        let page = continuum_host::page::size().map_err(|_| Refused::NotAddressable(NotAddressable::PageUnknown))?;
        Ok(Self { queue: device.new_command_queue(), device, page, wraps: std::sync::atomic::AtomicU64::new(0) })
    }

    /// The `len` bytes at `at` as a buffer over those bytes themselves.
    fn view(&self, at: NonNull<u8>, len: usize) -> Result<Buffer, Refused> {
        if !(at.as_ptr() as usize).is_multiple_of(self.page) {
            return Err(Refused::NotAddressable(NotAddressable::Unaligned));
        }
        if !len.is_multiple_of(self.page) {
            return Err(Refused::NotAddressable(NotAddressable::PartialPage));
        }
        let length = len as u64; // usize to u64: lossless on every target Metal runs on
        self.wraps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Ok(self.device.new_buffer_with_bytes_no_copy(at.as_ptr().cast(), length, MTLResourceOptions::StorageModeShared, None))
    }

    /// How many buffers it has wrapped over host memory since it was made.
    pub fn wraps(&self) -> u64 {
        self.wraps.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// `len` bytes of this device's own, as another owner (an engine) holds its buffers: what a range is lent from.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub(crate) fn owned(&self, len: usize) -> Buffer {
        self.device.new_buffer(len as u64, MTLResourceOptions::StorageModeShared) // usize to u64: lossless on every target Metal runs on
    }
}

/// A kernel compiled for this device: its pipeline, and whether its source takes the grid after its parameters
/// ([`Kernel::GRID`](crate::Kernel::GRID)). Reflection proved the two agree when it was compiled, so a step binds a
/// grid exactly where its function reads one.
pub struct Compiled {
    pipeline: ComputePipelineState,
    takes_grid: bool,
}

/// How a compiled function's reflection differs from what its kernel declares.
enum Differs {
    Buffer(usize),
    NotABuffer(String),
}

/// What a reflected argument is, as Metal numbers it (`MTLArgumentType`): asked of the object itself, since
/// the binding's enum for it is deprecated with no replacement there. `None` when the object would not say,
/// which no caller treats as a buffer.
fn kind(argument: &metal::ArgumentRef) -> Option<u64> {
    use objc::Message;
    // SAFETY: `type` is a property of every MTLArgument, takes no arguments and returns an NSUInteger.
    unsafe { argument.send_message::<(), u64>(objc::runtime::Sel::register("type"), ()) }.ok()
}

const BUFFER: u64 = 0;
/// Memory a thread group shares for one dispatch: declared by the function, bound by nobody.
const THREADGROUP_MEMORY: u64 = 1;

/// The first way a compiled function does not treat its arguments as `binds` declares. Every bound argument of
/// a kernel here is a buffer: its binds in order, then its parameters. Refused: an argument that is not a
/// buffer (a texture's index 0 is another table's, and would read as buffer 0), a bind the function does not
/// report, one it can write that the kernel only reads (the regions other submissions read meanwhile), one it
/// cannot write that the kernel holds alone to write, parameters it can write, and any buffer past the parameters.
fn differs(says: &ComputePipelineReflectionRef, binds: &[Access], grid: bool) -> Option<Differs> {
    let arguments = says.arguments();
    let all: Vec<_> = (0..arguments.count()).filter_map(|at| arguments.object_at(at)).collect();
    if let Some(other) = all.iter().find(|argument| !matches!(kind(argument), Some(BUFFER | THREADGROUP_MEMORY))) {
        return Some(Differs::NotABuffer(other.name().to_owned()));
    }
    // a buffer's index in a function's argument table is under 31
    let said: Vec<(usize, bool)> = all.iter().filter(|argument| kind(argument) == Some(BUFFER)).map(|argument| (argument.index() as usize, argument.access() == MTLArgumentAccess::ReadOnly)).collect();
    let reads = |buffer: usize| said.iter().find(|(index, _)| *index == buffer).map(|(_, reads)| *reads);
    let bind = binds.iter().enumerate().find_map(|(buffer, access)| (reads(buffer) != Some(*access == Access::Read)).then_some(buffer));
    // after the binds: the parameters and, for a kernel that says so, the grid; both only read
    let last = binds.len() + usize::from(grid);
    let past = said.iter().find_map(|(buffer, reads)| (*buffer > last || (*buffer >= binds.len() && !reads)).then_some(*buffer));
    // a kernel that is handed the grid has a source that takes it
    let untaken = (grid && reads(last).is_none()).then_some(last);
    bind.or(past).or(untaken).map(Differs::Buffer)
}

/// A range of a buffer on this device that another owner holds, lent to one submission to write.
pub struct Lent<'a> {
    buffer: &'a metal::BufferRef,
    offset: u64,
    len: usize,
    /// The queue its owner reads the range on, when the owner says: the submission is encoded there, so the
    /// device runs it ahead of whatever the owner commits next. Without one the submission is on this adapter's own.
    ordered_on: Option<&'a metal::CommandQueueRef>,
}

impl<'a> Lent<'a> {
    /// `len` bytes at `offset` in `buffer`. Refused when the buffer does not hold them, or when the range starts
    /// or ends inside a word: a kernel addresses its binds as 4-byte words (`device float *`), and Metal leaves
    /// a bind off that alignment undefined.
    ///
    /// # Safety
    /// Nothing else reads or writes that range until the submission it is lent to has returned, and the buffer
    /// is this adapter's device's.
    pub unsafe fn new(buffer: &'a metal::BufferRef, offset: u64, len: usize) -> Result<Self, Refused> {
        let word = std::mem::size_of::<u32>();
        let end = u64::try_from(len).ok().and_then(|len| offset.checked_add(len));
        match end {
            Some(end) if end <= buffer.length() => match offset.is_multiple_of(word as u64) && len.is_multiple_of(word) {
                true => Ok(Self { buffer, offset, len, ordered_on: None }),
                false => Err(Refused::NotAddressable(NotAddressable::SplitsAWord)),
            },
            _ => Err(Refused::NotAddressable(NotAddressable::PastItsBuffer)),
        }
    }

    /// As [`Lent::new`], for a range whose owner will read it on `queue` (an engine's graph input, read by the
    /// graph it commits next): the submission is encoded on that queue, borrowed for the call and never kept.
    ///
    /// # Safety
    /// As [`Lent::new`], and `queue` is a queue of this adapter's device.
    pub unsafe fn ordered(buffer: &'a metal::BufferRef, offset: u64, len: usize, queue: &'a metal::CommandQueueRef) -> Result<Self, Refused> {
        // SAFETY: the caller's promise is this function's
        Ok(Self { ordered_on: Some(queue), ..unsafe { Self::new(buffer, offset, len) }? })
    }
}

/// An engine's graph input as the engine lends it across its C boundary: its `MTLBuffer`, where the input begins in
/// it, and the `MTLCommandQueue` the engine reads it on. Borrowed for the engine's call and never retained.
pub struct EngineInput<'a> {
    buffer: &'a metal::BufferRef,
    offset: u64,
    queue: &'a metal::CommandQueueRef,
}

impl EngineInput<'_> {
    /// # Safety
    /// For the life of what this returns, `buffer` is a live `id<MTLBuffer>` and `queue` a live `id<MTLCommandQueue>`.
    pub unsafe fn borrowed(buffer: NonNull<std::ffi::c_void>, offset: u64, queue: NonNull<std::ffi::c_void>) -> Self {
        use metal::foreign_types::ForeignTypeRef;
        // SAFETY: the caller's promise is this function's
        unsafe { Self { buffer: metal::BufferRef::from_ptr(buffer.as_ptr().cast()), offset, queue: metal::CommandQueueRef::from_ptr(queue.as_ptr().cast()) } }
    }
}

impl Metal {
    /// The first `len` bytes of an engine's input, lent to one submission the engine's next work is ordered behind
    /// ([`Lent::ordered`]). Refused when the buffer or the queue is another device's: this adapter's kernels are
    /// compiled for its own.
    ///
    /// # Safety
    /// As [`Lent::new`].
    pub unsafe fn lends<'a>(&self, input: &EngineInput<'a>, len: usize) -> Result<Lent<'a>, Refused> {
        use metal::foreign_types::{ForeignType, ForeignTypeRef};
        let ours = self.device.as_ptr();
        if input.buffer.device().as_ptr() != ours || input.queue.device().as_ptr() != ours {
            return Err(Refused::NotAddressable(NotAddressable::AnothersDevice));
        }
        // SAFETY: the caller's promise is this function's, and both objects were just seen to be this device's
        unsafe { Lent::ordered(input.buffer, input.offset, len, input.queue) }
    }
}

impl Device for Metal {
    type Source = &'static str;
    type Compiled = Compiled;
    type Lent<'a> = Lent<'a>;

    fn lent_len(lent: &Lent<'_>) -> usize {
        lent.len
    }

    fn compile<K: On<Self>>(&self) -> Result<Compiled, Refused> {
        let refused = |why: String| Refused::Compile { kernel: K::NAME, why };
        let library = self.device.new_library_with_source(K::SOURCE, &CompileOptions::new()).map_err(refused)?;
        let function = library.get_function(K::NAME, None).map_err(refused)?;
        let described = ComputePipelineDescriptor::new();
        described.set_compute_function(Some(&function));
        let (pipeline, says) = self.device.new_compute_pipeline_state_with_reflection(&described, MTLPipelineOption::ArgumentInfo).map_err(refused)?;
        match differs(&says, K::BINDS, K::GRID) {
            Some(Differs::Buffer(buffer)) => Err(Refused::BindsDiffer { kernel: K::NAME, buffer }),
            Some(Differs::NotABuffer(name)) => Err(Refused::NotABuffer { kernel: K::NAME, name }),
            None => Ok(Compiled { pipeline, takes_grid: K::GRID }),
        }
    }

    fn run(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused> {
        // the command buffer and encoder are autoreleased: without a pool they live as long as the thread
        objc::rc::autoreleasepool(|| {
            let began = Instant::now();
            // the device writes the held regions through their exclusive borrow, which `scope` keeps until the wait
            // below returns
            let commands = self.encode(scope, steps)?;
            commands.commit();
            commands.wait_until_completed();
            ran(&commands, began)
        })
    }
}

/// What the device says of a command buffer whose work has ended.
fn ran(commands: &CommandBufferRef, began: Instant) -> Result<Ran, Refused> {
    match commands.status() {
        MTLCommandBufferStatus::Completed => Ok(Ran { took: began.elapsed() }),
        _ => Err(Refused::Failed),
    }
}

impl Metal {
    /// `steps` over `scope` encoded into one command buffer, not yet committed. Every bind is found before the
    /// encoder exists, so a refusal leaves nothing half encoded. The buffer keeps what it binds until its work ends.
    fn encode(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<metal::CommandBuffer, Refused> {
        // What an opening or a plan keeps is bound where it is kept (`metal/registered.rs`): a held view at its offset in
        // its mapping's buffer, a plan's tables, a fitting's scratch. Only what belongs to this run alone is wrapped here:
        // a bare region, a view with no opening, the caller's output.
        let shared = (scope.shared.iter())
            .map(|read| match read {
                Read::Region(region) => Ok((Bound::Run(self.view(region.as_ptr(), region.len())?), 0)),
                Read::Tables(plan) => Ok((Bound::Kept(plan.on(self)?), 0)),
                Read::View(view) => {
                    let (base, mapped_len, start) = view.mapping();
                    let bound = match view.registration(self)? {
                        Some(kept) => Bound::Kept(kept),
                        None => Bound::Run(self.view(base, mapped_len)?),
                    };
                    Ok((bound, start as u64)) // usize to u64: lossless on every target Metal runs on
                }
            })
            .collect::<Result<Vec<_>, Refused>>()?;
        let held = (scope.held.iter_mut())
            .map(|writable| match writable {
                Writable::Scratch(owner) => Ok(Bound::Kept(owner.registration(self)?)),
                Writable::Output(region) => {
                    let bytes = region.as_mut_slice();
                    Ok(Bound::Run(self.view(NonNull::from(&mut *bytes).cast(), bytes.len())?))
                }
            })
            .collect::<Result<Vec<_>, Refused>>()?;
        // a lent range is its owner's buffer at its offset
        let buffer = |slot: &Slot| {
            let found = match *slot {
                Slot::Shared(at) => shared.get(at).map(|(bound, offset)| (bound.buffer(), *offset)),
                Slot::Held(at) => held.get(at).map(|bound| (bound.buffer(), 0)),
                Slot::Lent(at) => scope.lent.get(at).map(|lent| (lent.buffer, lent.offset)),
            };
            found.ok_or(Refused::NoSuchSlot { slot: *slot })
        };
        let bound = steps.iter().map(|step| step.slots.iter().map(buffer).collect::<Result<Vec<_>, _>>()).collect::<Result<Vec<_>, _>>()?;
        // one submission has one order: where a lent range's owner reads it, or this adapter's own queue
        let queue = scope.lent.iter().find_map(|lent| lent.ordered_on).unwrap_or(&self.queue); // not a fallback: a range lent with no order of its owner's is ordered by nobody else
        let commands = queue.new_command_buffer();
        let encoder = commands.new_compute_command_encoder();
        for (step, binds) in steps.iter().zip(&bound) {
            encoder.set_compute_pipeline_state(&step.compiled.pipeline);
            for (bind, (buffer, offset)) in binds.iter().enumerate() {
                encoder.set_buffer(bind as u64, Some(buffer), *offset);
            }
            encoder.set_bytes(step.slots.len() as u64, step.params.len() as u64, step.params.as_ptr().cast());
            if step.compiled.takes_grid {
                let grid = [step.grid.width, step.grid.height];
                encoder.set_bytes(step.slots.len() as u64 + 1, std::mem::size_of_val(&grid) as u64, grid.as_ptr().cast());
            }
            let across = step.compiled.pipeline.thread_execution_width();
            let down = (step.compiled.pipeline.max_total_threads_per_threadgroup() / across).max(1);
            let groups = MTLSize { width: u64::from(step.grid.width).div_ceil(across), height: u64::from(step.grid.height).div_ceil(down), depth: 1 };
            encoder.dispatch_thread_groups(groups, MTLSize { width: across, height: down, depth: 1 });
        }
        encoder.end_encoding();
        // kept by its own handle: the queue it came from is its lender's for this call only
        Ok(commands.to_owned())
    }
}

/// A range of a buffer on this device that its owner gives to one submission: [`Lent`], owned.
pub struct Permit {
    buffer: Buffer,
    offset: u64,
    len: usize,
}

impl Permit {
    /// `len` bytes at `offset` in `buffer`, which this permit keeps alive. Refused as [`Lent::new`] refuses.
    ///
    /// # Safety
    /// Nothing else reads or writes that range from the commit of the submission this permit is given to until
    /// that submission lands, and the buffer is this adapter's device's.
    pub unsafe fn new(buffer: &metal::BufferRef, offset: u64, len: usize) -> Result<Self, Refused> {
        // SAFETY: the caller's promise covers this check's borrow, which reads and writes nothing
        unsafe { Lent::new(buffer, offset, len) }?;
        Ok(Self { buffer: buffer.to_owned(), offset, len })
    }

    /// The buffer its range lies in, for the owner that takes it back.
    pub fn buffer(&self) -> &metal::BufferRef {
        &self.buffer
    }

    /// Where its range starts in that buffer.
    pub fn offset(&self) -> u64 {
        self.offset
    }
}

/// A submission encoded into a command buffer that holds what it binds, not yet committed.
pub struct Encoded {
    commands: metal::CommandBuffer,
    began: Instant,
}

impl Encoded {
    /// Commit the submission and give its command buffer to the owner whose queue it was encoded on
    /// ([`Lent::ordered`]): that owner's own fence waits it, so nothing here is told when it lands.
    pub fn commit(self) -> Committed {
        self.commands.commit();
        Committed(self.commands)
    }
}

/// A committed submission. Its owner keeps this until the engine has taken its own reference, and may keep it
/// until the work has landed; dropped, the device still ends the work it holds.
pub struct Committed(metal::CommandBuffer);

impl Committed {
    /// The `id<MTLCommandBuffer>`, to hand back across the engine's C boundary. Valid while this is kept.
    pub fn handle(&self) -> *mut std::ffi::c_void {
        use metal::foreign_types::ForeignType;
        self.0.as_ptr().cast()
    }

    /// Where the device is with it.
    pub fn status(&self) -> MTLCommandBufferStatus {
        self.0.status()
    }
}
impl Queues for Metal {
    type Permit = Permit;
    type Begun = Encoded;

    fn lend(permit: &mut Permit) -> Lent<'_> {
        Lent { buffer: &permit.buffer, offset: permit.offset, len: permit.len, ordered_on: None }
    }

    unsafe fn begin(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Encoded, Refused> {
        // the encoder is autoreleased; the command buffer is kept past the pool by its own handle
        objc::rc::autoreleasepool(|| {
            let began = Instant::now();
            Ok(Encoded { commands: self.encode(scope, steps)?, began })
        })
    }

    fn finish<L: Lands>(&self, begun: Encoded, landed: L) {
        let Encoded { commands, began } = begun;
        // Metal calls the handler once, on a thread of its own, when the buffer's work has ended either way
        let landed = std::cell::Cell::new(Some(landed));
        let handler = block::ConcreteBlock::new(move |done: &CommandBufferRef| {
            if let Some(landed) = landed.take() {
                landed.land(ran(done, began));
            }
        })
        .copy();
        commands.add_completed_handler(&handler);
        commands.commit();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kernel, Pass, Sealed};

    /// A kernel over one region and a source for it, to hold against each other.
    macro_rules! kernel {
        ($kernel:ident, $name:literal, $access:expr, $arguments:literal) => {
            kernel!($kernel, $name, $access, $arguments, false);
        };
        ($kernel:ident, $name:literal, $access:expr, $arguments:literal, $grid:literal) => {
            struct $kernel;
            impl Sealed for $kernel {}
            impl Kernel for $kernel {
                const NAME: &'static str = $name;
                const BINDS: &'static [Access] = &[$access];
                const GRID: bool = $grid;
                type Params = u32;
            }
            impl On<Metal> for $kernel {
                const SOURCE: &'static str = concat!(
                    "#include <metal_stdlib>\nusing namespace metal;\nkernel void ",
                    $name,
                    "(",
                    $arguments,
                    ", uint2 at [[thread_position_in_grid]]) { uint read = bytes[at.x] + p; if (read == 0x7fffffff) { return; } }"
                );
            }
        };
    }

    kernel!(Reads, "reads", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(Writes, "writes", Access::Write, "device uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(WritesShared, "writes_shared", Access::Read, "device uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(NeverWrites, "never_writes", Access::Write, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(WritesParams, "writes_params", Access::Read, "device const uchar *bytes [[buffer(0)]], device uint &p [[buffer(1)]]");
    kernel!(BindsPast, "binds_past", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]], device uchar *more [[buffer(2)]]");
    kernel!(TakesTexture, "takes_texture", Access::Read, "texture2d<float> seen [[texture(0)]], device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(SharesAGroup, "shares_a_group", Access::Read, "threadgroup uint *scratch, device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]");
    kernel!(BindsElsewhere, "binds_elsewhere", Access::Read, "device const uchar *bytes [[buffer(1)]], constant uint &p [[buffer(2)]]");
    kernel!(TakesGrid, "takes_grid", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]], constant uint2 &grid [[buffer(2)]]", true);
    kernel!(GridUntold, "grid_untold", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]], constant uint2 &grid [[buffer(2)]]");
    kernel!(GridUntaken, "grid_untaken", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]]", true);
    kernel!(WritesGrid, "writes_grid", Access::Read, "device const uchar *bytes [[buffer(0)]], constant uint &p [[buffer(1)]], device uint2 &grid [[buffer(2)]]", true);

    fn compiled<K: On<Metal>>() -> Result<(), Refused> {
        match Metal::system() {
            Ok(metal) => Pass::<K, Metal>::compile(&metal).map(|_| ()),
            Err(refused) => panic!("test: this node was built with the Metal adapter and has no device for it: {refused}"),
        }
    }

    // what this catches: a source that writes a region its kernel says it only reads. A submission shares that
    // region with every other reader (`Scope::shared`), so the write would land under them with no borrow held;
    // and a source binding a buffer its kernel never declared would index whatever the encoder last left there.
    #[test]
    fn a_source_that_treats_a_buffer_otherwise_than_its_kernel_declares_does_not_compile() {
        assert_eq!(compiled::<Reads>(), Ok(()), "a source that only reads what its kernel reads");
        assert_eq!(compiled::<Writes>(), Ok(()), "a source that can write what its kernel writes");
        assert_eq!(compiled::<WritesShared>(), Err(Refused::BindsDiffer { kernel: "writes_shared", buffer: 0 }));
        assert_eq!(compiled::<NeverWrites>(), Err(Refused::BindsDiffer { kernel: "never_writes", buffer: 0 }));
        assert_eq!(compiled::<WritesParams>(), Err(Refused::BindsDiffer { kernel: "writes_params", buffer: 1 }));
        assert_eq!(compiled::<BindsPast>(), Err(Refused::BindsDiffer { kernel: "binds_past", buffer: 2 }));
        assert_eq!(compiled::<BindsElsewhere>(), Err(Refused::BindsDiffer { kernel: "binds_elsewhere", buffer: 0 }));
        // the grid, after the parameters: taken exactly when the kernel says it is handed one, and only read
        assert_eq!(compiled::<TakesGrid>(), Ok(()));
        assert_eq!(compiled::<GridUntold>(), Err(Refused::BindsDiffer { kernel: "grid_untold", buffer: 2 }), "nothing binds a grid its kernel never declared");
        assert_eq!(compiled::<GridUntaken>(), Err(Refused::BindsDiffer { kernel: "grid_untaken", buffer: 2 }));
        assert_eq!(compiled::<WritesGrid>(), Err(Refused::BindsDiffer { kernel: "writes_grid", buffer: 2 }));
    }

    // what this catches: a fit wrapping its plan's tables and its own scratch again on every run, as it did before an
    // opening and a plan kept their device bindings (`Registers`). The frame and the output here are bare regions, this
    // run's alone, so each run wraps exactly those two; a second fitting of the same plan adds its scratch and nothing
    // for the tables they share.
    #[test]
    fn a_plans_tables_and_a_fittings_scratch_are_wrapped_once_however_many_frames_are_fitted() -> Result<(), Box<dyn std::error::Error>> {
        use crate::fit::{proof::CASES, Fits, Plan};
        use continuum_blocks::{fixtures::Pages, Regions, TierKind};
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let pages = Pages(TierKind::Unified);
        let case = &CASES[6];
        let (framed, target) = case.layout()?;
        let (frame, plan) = (case.frame(&pages)?, std::sync::Arc::new(Plan::new(&pages, framed, target)?));
        let (mut first, mut second) = (plan.working(&pages)?, plan.working(&pages)?);
        let mut out = pages.region(first.fitted_bytes())?;
        let fit = metal.fit()?;
        let before = metal.wraps();
        fit.run(&metal, &frame, &mut first, &mut out)?;
        assert_eq!(metal.wraps() - before, 4, "the first run wraps its frame, the tables, its scratch and its output");
        for _ in 0..7 {
            fit.run(&metal, &frame, &mut first, &mut out)?;
        }
        assert_eq!(metal.wraps() - before, 4 + 7 * 2, "each later run wraps only its frame and its output");
        fit.run(&metal, &frame, &mut second, &mut out)?;
        assert_eq!(metal.wraps() - before, 4 + 7 * 2 + 3, "a second fitting of the plan wraps its own scratch and shares the tables");
        Ok(())
    }

    // what this catches: a range lent at an offset a kernel's float pointer cannot address, or reaching past its
    // owner's buffer, getting as far as a device.
    // what this catches: the Metal source of the luma pass down making other bytes than the reference device, whose
    // bytes are the CPU reduction's (`luma::tests`)
    // (a channel other than the first read from a working pixel, a level looked up outside the table).
    #[test]
    fn metals_luma_plane_is_the_cpu_reductions_bytes() -> Result<(), Box<dyn std::error::Error>> {
        use crate::fit::proof::{luma_of, Luma, CASES};
        use continuum_blocks::{fixtures::Pages, TierKind};
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let to = std::num::NonZeroU32::new(64).zip(std::num::NonZeroU32::new(36)).ok_or("test: a size")?;
        let mut planar = 0;
        for case in &CASES {
            let (Some(Luma { made, .. }), Some(reference)) = (luma_of(&metal, &Pages(TierKind::Unified), case, to)?, luma_of(&crate::Cpu, &Pages(TierKind::Unified), case, to)?) else { continue };
            assert!(made == reference.made, "{}: Metal's luma differs from the reference device's", case.name);
            planar += 1;
        }
        assert_eq!(planar, 5);
        Ok(())
    }

    // what this catches: the Metal source of a built-in filter making other bytes than its CPU body (a neighbour
    // read past an edge, a sum or bias that wraps in 32 bits, a shift of a word or more undefined on the GPU), and a
    // kernel handed the wrong grid after its parameters. Width 37 also proves the kernel indexes by the plane's
    // width, not the dispatch's (which is rounded up to the thread group).
    #[test]
    fn metals_convolution_is_its_cpu_bodys_bytes() -> Result<(), Box<dyn std::error::Error>> {
        use crate::filter::convolve::{Convolve3, Weights};
        use crate::filter::{Filtered, Over};
        use crate::{Cpu, Grid};
        use continuum_blocks::{fixtures::Pages, Regions, TierKind};
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let grid = Grid { width: 37, height: 53 };
        let len = 37 * 53;
        let page = || Pages(TierKind::Unified).region(len);
        let mut source = page()?;
        for (at, sample) in source.as_mut_slice().iter_mut().enumerate() {
            *sample = (at * 37 % 251) as u8;
        }
        let (reference, device) = (Filtered::<Convolve3, Cpu>::on(&Cpu)?, Filtered::<Convolve3, Metal>::on(&metal)?);
        let centre = |tap: i32, shift: u32, bias: i32| Weights { taps: [0, 0, 0, 0, tap, 0, 0, 0, 0], shift, bias };
        let edge = Weights { taps: [-1, 0, 1, -2, 0, 2, -1, 0, 1], shift: 0, bias: 128 };
        let cases = [Weights::SAME, Weights::SOFT, edge, Weights { taps: [i32::MAX; 9], shift: 0, bias: i32::MAX }, Weights { taps: [i32::MIN; 9], shift: 0, bias: i32::MIN }, centre(i32::MAX, 31, 0), centre(i32::MAX, 200, 7), centre(-1, 1, 3)];
        for weights in cases {
            let (mut expected, mut made) = (page()?, page()?);
            made.as_mut_slice().fill(0xEE);
            reference.run(&Cpu, Over { inputs: &[&source], output: &mut expected, grid, params: &weights })?;
            device.run(&metal, Over { inputs: &[&source], output: &mut made, grid, params: &weights })?;
            assert!(made.as_slice()[..len] == expected.as_slice()[..len], "{weights:?}");
            assert!(made.as_slice()[len..].iter().all(|byte| *byte == 0xEE) && made.len() > len, "nothing past the plane is written: {weights:?}");
        }
        Ok(())
    }

    #[test]
    fn a_lent_range_lies_on_whole_words_inside_its_buffer() {
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let owner = metal.owned(64);
        // SAFETY: the buffer is this test's alone and no submission is made over any of these ranges
        let lent = |offset: u64, len: usize| unsafe { Lent::new(&owner, offset, len) }.map(|lent| (lent.offset, lent.len));
        let refused = |why| Err(Refused::NotAddressable(why));
        assert_eq!(lent(8, 48), Ok((8, 48)), "a whole-word range off the buffer's first byte");
        assert_eq!(lent(1, 48), refused(NotAddressable::SplitsAWord), "it starts inside a word");
        assert_eq!(lent(8, 46), refused(NotAddressable::SplitsAWord), "it ends inside a word");
        assert_eq!(lent(32, 36), refused(NotAddressable::PastItsBuffer), "four bytes more than the buffer holds");
        assert_eq!(lent(u64::MAX - 3, 8), refused(NotAddressable::PastItsBuffer), "an end past what an offset can say");
    }

    // what this catches: a fit into an engine's graph input committed on this adapter's own queue, where nothing
    // orders it ahead of the graph that reads the input. Encoded on the owner's queue, waiting only the owner's
    // NEXT command buffer is enough for the fitted frame to be whole: the same floats a waited run leaves.
    #[test]
    fn a_fit_into_a_range_its_owner_orders_has_landed_when_the_owners_next_work_has() -> Result<(), Box<dyn std::error::Error>> {
        use crate::fit::{proof, proof::CASES, Fits, Fitting, Rows};
        use continuum_blocks::{fixtures::Pages, Regions, TierKind};
        use continuum_host::mapped_region::Mapping;
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let pages = Pages(TierKind::Unified);
        let case = &CASES[5];
        let (framed, target) = case.layout()?;
        let frame = case.frame(&pages)?;
        let fit = metal.fit()?;
        let mut waited = Fitting::new(&pages, framed, target)?;
        let (at, len) = (proof::lent_at(&waited), waited.fitted_bytes());
        let floats = |owner: &Buffer| {
            // SAFETY: a shared-storage buffer's contents are `length` bytes of host memory, read after its work ended
            proof::bits(unsafe { std::slice::from_raw_parts(owner.contents().cast::<u8>().add(at), len) })
        };
        let reference = metal.owned(at + len);
        // SAFETY: the buffer is this test's alone and is read only after the run returned
        fit.run_into(&metal, &frame, &mut waited, unsafe { Lent::new(&reference, at as u64, len) }?)?; // usize to u64: lossless on every target Metal runs on

        // the engine's side: a queue of its own on the same device, and the buffer its graph will read
        let (engine, input) = (metal.device.new_command_queue(), metal.owned(at + len));
        let source = proof::ringed(&pages, &frame, 4160)?;
        // as the engine's writer holds them: one plan for the layout, the rows lent to this frame alone
        let plan = crate::fit::Plan::new(&pages, framed, target)?;
        let mut short = crate::Addressed::new(pages.region(1)?);
        assert!(short.mapped_len() < plan.working_bytes(), "test: the case's rows outgrow one page");
        assert!(matches!(Rows::new(&plan, &mut short), Err(crate::fit::FitRefused::WorkingShort { .. })), "rows too short for the plan are refused before any device work");
        let mut working = crate::Addressed::new(pages.region(plan.working_bytes())?);
        // SAFETY: source, plan, rows and input live to the end of this test, past the wait below, and nothing else writes them
        // the engine's two handles as its C boundary lends them; another device's are refused by name
        use metal::foreign_types::ForeignType;
        let handle = |object: *mut std::ffi::c_void| NonNull::new(object).ok_or("test: a null Metal object");
        // SAFETY: both objects are this test's and outlive the borrow
        let lent = unsafe { EngineInput::borrowed(handle(input.as_ptr().cast())?, at as u64, handle(engine.as_ptr().cast())?) }; // usize to u64: lossless on every target Metal runs on
        // SAFETY: as above, and the range is read only after the wait below
        let begun = unsafe { fit.begin_into(&metal, &source, Rows::new(&plan, &mut working)?, metal.lends(&lent, len)?) }?;
        let ours = begun.commit();
        let next = engine.new_command_buffer();
        next.commit();
        next.wait_until_completed();
        assert_eq!(ours.status(), MTLCommandBufferStatus::Completed, "the owner's next work ended, so the fit before it on that queue has");
        assert_eq!(floats(&input), floats(&reference), "the same floats as a run that was waited");
        Ok(())
    }
    // what this catches: a field that binds the device or its compiled fit to one thread. An engine's frame adapter
    // holds both for every preparation worker, and a writer carries its committed buffer to the engine's thread.
    #[test]
    fn the_device_its_fit_and_a_committed_submission_cross_threads() {
        fn shared<T: Send + Sync>() {}
        fn sent<T: Send>() {}
        shared::<Metal>();
        shared::<crate::fit::Fit<Metal>>();
        sent::<Committed>();
        sent::<crate::Addressed<continuum_blocks::Region>>();
    }
    // what this catches: reflection read without asking what each argument is. A texture's index 0 belongs to the
    // texture table, so it was taken for buffer 0 and the real buffer 0 never checked (card 987f9854); nothing is
    // ever bound there, so such a source is refused by the argument's name. Thread-group memory is bound by nobody
    // and stays allowed.
    #[test]
    fn an_argument_that_is_not_a_buffer_is_refused_by_name_and_group_memory_is_not_one() {
        assert_eq!(compiled::<TakesTexture>(), Err(Refused::NotABuffer { kernel: "takes_texture", name: "seen".to_owned() }));
        assert_eq!(compiled::<SharesAGroup>(), Ok(()));
    }
}
