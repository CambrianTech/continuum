//! Where a shadow's optimizer state lives (MIND-PARTS.md §8c point 3): memory the caller owns, her gene's block,
//! instead of a buffer native code allocates. The crate names only the contract; the block layer behind it is the
//! caller's (the persona tier maps her gene's file through `continuum-blocks`).

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Mutex;

use super::sys;

/// Memory given for a shadow's optimizer state: `len` bytes at `data`, `steps` the slot its committed step count is
/// kept in, `restored` when the memory holds state saved before (its moments are kept, never zeroed).
pub struct OptimizerBlock {
    pub data: NonNull<u8>,
    pub len: usize,
    pub steps: NonNull<i64>,
    pub restored: bool,
}

/// What gives a shadow's optimizer its memory. Asked once, when native code first allocates the optimizer: `bytes`
/// at `alignment`, for the static tensors `layout` fingerprints (memory restored for another layout must be refused,
/// whatever its size). The memory must stay where it is until the shadow's optimizer is released (`release_shadow`):
/// native code keeps pointers into it between steps. `None` refuses, and the step that asked fails by name.
pub trait OptimizerStorage: Send {
    fn give(&mut self, bytes: usize, layout: u64, alignment: usize) -> Option<OptimizerBlock>;
    /// Write what the optimizer changed through to the memory's backing (a file's pages to the file), so a copy taken
    /// now holds every committed step. Called with the engine settled.
    fn flush(&mut self) -> std::io::Result<()>;
    /// Write what the optimizer changed through to the backing, then give up its resident pages; the next step's read
    /// faults them back (UNIFIED-PAGING.md, a page move, never an encoding). Called with the engine settled. Answers
    /// the bytes still resident after, as the OS measures them: what the holder's lease may shrink to.
    fn demote(&mut self) -> std::io::Result<Demoted>;
}

/// What a demote of a shadow's optimizer state did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Demoted {
    /// Its pages were written back and given up; `resident` bytes remain in memory, measured by the OS.
    Paged { resident: u64 },
    /// It has no block of ours: native code holds its state (a device that cannot map host memory, until the
    /// staging ring carries it), so there is nothing here to page.
    NotGiven,
}

/// A shadow's storage, held where native code can reach it through one pointer for the optimizer's life.
pub type OptimizerStore = Box<Mutex<Box<dyn OptimizerStorage>>>;

/// The fork's storage callback over an [`OptimizerStore`]: `user_data` is the store's `Mutex`.
pub(super) unsafe extern "C" fn give(bytes: usize, layout: u64, alignment: usize, block: *mut sys::llama_opt_block, user_data: *mut c_void) -> bool {
    // SAFETY: `user_data` is the shadow's store, which outlives its optimizer (`Learner::select` passes it; the seat
    // releases the optimizer before dropping the shadow); `block` is native code's own out-parameter.
    let (store, block) = unsafe { (&*user_data.cast::<Mutex<Box<dyn OptimizerStorage>>>(), &mut *block) };
    let Ok(mut store) = store.lock() else { return false }; // poisoned: a give panicked before, nothing to trust
    let Some(given) = store.give(bytes, layout, alignment) else { return false };
    block.data = given.data.as_ptr().cast();
    block.size = given.len;
    block.steps = given.steps.as_ptr();
    block.restored = given.restored;
    true
}

/// What a flush of a shadow's optimizer state did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flushed {
    /// Its block's changes reached its backing.
    Written,
    /// It has no block: native code holds its state, and no file has it to copy.
    NoBlock,
}

impl super::Shadow {
    /// Write her optimizer block through to its file before a copy of it is taken (a generation's checkpoint). Call
    /// with the engine settled, so no step is writing it.
    pub fn flush_optimizer(&self) -> std::io::Result<Flushed> {
        let Some(store) = &self.storage else { return Ok(Flushed::NoBlock) };
        let mut store = store.lock().map_err(|_| std::io::Error::other("her optimizer store was poisoned by a panic"))?;
        store.flush().map(|()| Flushed::Written)
    }

    /// Page her optimizer block out between lessons: written back, its resident pages given up. Call with the engine
    /// settled, so no step is reading or writing it.
    pub fn demote_optimizer(&self) -> std::io::Result<Demoted> {
        let Some(store) = &self.storage else { return Ok(Demoted::NotGiven) };
        let mut store = store.lock().map_err(|_| std::io::Error::other("her optimizer store was poisoned by a panic"))?;
        store.demote()
    }
}
