//! A persona's native blocks and token history (the fork's CONTINUUM-ENGINE 4.14 seam,
//! `llama_persona_*`): her state moves out of and back into the engine as raw copies, never
//! serialized, tokenized or re-prefilled, and only under the owner she was made for (the native save
//! stamps it, the native load and bind refuse anyone else). The persona engine's tier adapters call this; nothing here chooses when.

use std::ptr::NonNull;
use std::sync::Arc;

use parking_lot::Mutex;

use super::Context;
use crate::sys;

/// Whose blocks these are: the persona and the epoch of her token history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PersonaOwner {
    pub persona: u64,
    pub epoch: u64,
}

/// A refusal from the fork, by its status name (`llama_persona_status_name`). Every refusal
/// leaves both sides as they were.
/// The fork refused a mind's row allowance: the context is not a unified pool, or the rows are none or more than
/// the pool's cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("a mind's storage cannot hold {rows} rows of this context: it is not a pool, or the pool has fewer cells")]
pub struct PoolRowsRefused {
    pub rows: u32,
}

/// The fork refused the minds a step carries: no rows said yet, none or more minds than the context has sequences,
/// or the worst-case reserve for them did not fit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("this context cannot step {minds} minds together: no rows said, no such number of sequences, or its reserve did not fit")]
pub struct PoolMindsRefused {
    pub minds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("persona move refused: {name}{}{}", OsSaid(*io), RecordSaid(record.as_deref()))]
pub struct PersonaRefusal {
    pub status: i32,
    pub name: String,
    /// For a file write or read that failed in the OS: the step and the OS's error (`llama_persona_last_io_failure`).
    pub io: Option<IoFailure>,
    /// For a record the fork read and refused: which of its checks refused it (`llama_persona_last_file_refusal`).
    /// `file_mismatch` alone names none of fourteen causes (the M5, 2026-12-10: 56 refused resumes, one status).
    pub record: Option<String>,
}

/// The OS's part of a refusal's text: the step and its error where the OS refused, nothing where it did not.
struct OsSaid(Option<IoFailure>);

impl std::fmt::Display for OsSaid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(io) => write!(f, " at {:?}, OS error {}", io.step, io.os_error),
            None => Ok(()),
        }
    }
}

/// The record's part of a refusal's text: which check refused it, where the fork read one.
struct RecordSaid<'a>(Option<&'a str>);

impl std::fmt::Display for RecordSaid<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            Some(why) => write!(f, ": {why}"),
            None => Ok(()),
        }
    }
}

impl PersonaRefusal {
    /// Another sequence still reads a page of this one. Only its return
    /// changes that dependency. Evicting or rebuilding the lender cannot.
    pub fn lent(&self) -> bool {
        i64::from(self.status) == i64::from(sys::llama_persona_status_LLAMA_PERSONA_STATUS_LENT)
    }

    /// A load into a unified pool found fewer free cells than her rows (or no free recurrent cell): nothing changed,
    /// and she loads once there is room (`LLAMA_PERSONA_STATUS_NO_FREE_CELL`, the fork's value, never its name).
    pub fn no_free_cell(&self) -> bool {
        i64::from(self.status) == i64::from(sys::llama_persona_status_LLAMA_PERSONA_STATUS_NO_FREE_CELL)
    }
}

/// The step of a persona file write or read the OS refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IoStep {
    Open,
    Write,
    Flush,
    Close,
    /// `<path>.tmp` over `<path>`: rename, or MoveFileEx on Windows (its error is GetLastError's).
    Replace,
    Read,
}

/// Why a persona file call failed in the OS: its step and the OS's error (errno or GetLastError; 0 for a read that met
/// the end of a short file).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IoFailure {
    pub step: IoStep,
    pub os_error: i32,
}

/// The failure her last file call recorded, when it was the OS's.
fn io_failure(persona: std::ptr::NonNull<sys::llama_persona>) -> Option<IoFailure> {
    // SAFETY: `persona` is live; the fork only reads her recorded failure.
    let receipt = unsafe { sys::llama_persona_last_io_failure(persona.as_ptr()) };
    let step = match receipt.step as sys::llama_persona_io_step {
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_OPEN => IoStep::Open,
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_WRITE => IoStep::Write,
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_FLUSH => IoStep::Flush,
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_CLOSE => IoStep::Close,
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_REPLACE => IoStep::Replace,
        sys::llama_persona_io_step_LLAMA_PERSONA_IO_READ => IoStep::Read,
        _ => return None, // none recorded: the refusal was not the OS's
    };
    Some(IoFailure { step, os_error: receipt.os_error })
}

/// Which check refused the record her last read named, when one did.
fn record_refusal(persona: std::ptr::NonNull<sys::llama_persona>) -> Option<String> {
    // SAFETY: `persona` is live; the fork returns a static NUL-terminated string, empty when no check refused.
    let why = unsafe { std::ffi::CStr::from_ptr(sys::llama_persona_last_file_refusal(persona.as_ptr())) };
    (!why.is_empty()).then(|| why.to_string_lossy().into_owned())
}

/// A file call's status, carrying the OS's failure when there was one.
fn file_status(code: i32, persona: std::ptr::NonNull<sys::llama_persona>) -> Result<(), PersonaRefusal> {
    status(code).map_err(|refusal| PersonaRefusal { io: io_failure(persona), ..refusal })
}

/// Why a bind was refused: the blocks are not the expected owner's, or the fork refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BindRefusal {
    #[error("these blocks are stamped {held:?}, not the expected {expected:?}")]
    WrongOwner { expected: PersonaOwner, held: Option<PersonaOwner> },
    #[error("these blocks were already saved by {held:?}: a fresh bind is only for blocks never saved")]
    NotFresh { held: PersonaOwner },
    #[error(transparent)]
    Native(#[from] PersonaRefusal),
}

/// The handle's stamp against the transfer's owner: equal persona AND epoch, or refused. A handle
/// never saved (no stamp) has nothing to bind.
fn owner_matches(held: Option<PersonaOwner>, expected: PersonaOwner) -> Result<(), BindRefusal> {
    match held {
        Some(held) if held == expected => Ok(()),
        held => Err(BindRefusal::WrongOwner { expected, held }),
    }
}

fn status(code: i32) -> Result<(), PersonaRefusal> {
    if code == 0 {
        return Ok(());
    }
    // SAFETY: the fork returns a static, NUL-terminated name for every status, unknown included.
    let name = unsafe { std::ffi::CStr::from_ptr(sys::llama_persona_status_name(code)) }
        .to_string_lossy()
        .into_owned();
    Err(PersonaRefusal { status: code, name, io: None, record: None })
}

/// A file path as the fork takes it; a path with an interior NUL is refused by name.
fn path_c(path: &std::path::Path) -> Result<std::ffi::CString, PersonaRefusal> {
    std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| PersonaRefusal { status: -1, name: format!("path {} holds a NUL byte", path.display()), io: None, record: None })
}

/// One page of her storage (UNIFIED-PAGING.md, "The pager"): a run of rows of every layer's K and V, kept resident or
/// let go together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    /// Its bytes on the device across every layer; 0 where her rows have not reached it.
    pub bytes: u64,
    pub resident: bool,
}

/// A run of her pages, `[first, first + count)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageRun {
    pub first: u32,
    pub count: u32,
}

/// Why her pages could not be read or changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResidencyRefused {
    #[error("she is bound: a step reads her pages")]
    Bound,
    #[error("her blocks are freed")]
    Gone,
    #[error("her attention's and indexer's pages are different runs of rows")]
    Mismatched,
    #[error("a run past her pages")]
    Range,
    #[error("the fork answered {0}, which it never says")]
    Unknown(i32),
}

impl ResidencyRefused {
    fn of(status: i32) -> Self {
        match status {
            -1 => Self::Bound,
            -2 => Self::Mismatched,
            -3 => Self::Range,
            other => Self::Unknown(other),
        }
    }
}

/// The device a mind's storage is paged on: its recommended working set, and every byte it has allocated (resident or
/// not, past the working set too).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceMemory {
    pub working_set: usize,
    pub allocated: usize,
}

/// What her last save or load copied, as the fork counted it when it queued the copies (`llama_persona_last_move`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveReceipt {
    pub kv_bytes: u64,
    pub rs_bytes: u64,
    /// Attention rows a save did not copy: the stream still held them as she was loaded.
    pub kept_rows: u64,
    /// Device queues the move waited on because her previous move's copies had not landed.
    pub waited: u64,
    /// Which of her moves this is (counted from 1): what a later [`MoveTime`] names.
    pub move_id: u64,
}

/// One of her earlier moves whose queued copies have landed, timed on the device (`llama_persona_take_move_times`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveTime {
    pub move_id: u64,
    pub direction: MoveDirection,
    /// The longest of its backends' copy time (backends overlap, never summed).
    pub device_us: u64,
    pub legs: u32,
    /// False where a backend queued her copies but could not time them.
    pub timed: bool,
}

/// Which way a move carried her blocks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MoveDirection {
    /// Into the engine's memory.
    #[default]
    In,
    /// Out of it.
    Out,
}

/// One persona's blocks and token history, owned once (freed with her).
pub struct PersonaBlocks {
    ptr: NonNull<sys::llama_persona>,
    /// Her storage's residency as the pager's worker reaches it: the same native persona, under one lock that every
    /// move of hers (bind, save) and her free also take, so a residency change never races a move.
    residency: Arc<Mutex<Option<Native>>>,
}

/// The native persona, reached from the pager's worker only under her residency lock.
struct Native(NonNull<sys::llama_persona>);

// SAFETY: the fork's residency calls touch only her storage's pages and flags; every call through `Native` is made under
// the lock her moves and her free also hold, so no two threads reach her storage at once.
unsafe impl Send for Native {}

/// A mind's storage residency, held by the memory owner on its own worker (UNIFIED-PAGING.md, "The pager"). Each call
/// takes her lock; once her blocks are freed every call answers [`ResidencyRefused::Gone`].
#[derive(Clone)]
pub struct ResidencyHandle(Arc<Mutex<Option<Native>>>);

impl ResidencyHandle {
    /// Her pages as they are now: each one's bytes and whether it is resident.
    pub fn pages(&self) -> Result<Vec<Page>, ResidencyRefused> {
        let held = self.0.lock();
        let Some(native) = held.as_ref() else { return Err(ResidencyRefused::Gone) };
        // SAFETY: her persona is live while the lock holds `Some`; a zero cap writes nothing and answers her page count.
        let count = unsafe { sys::llama_persona_pages(native.0.as_ptr(), 0, std::ptr::null_mut(), std::ptr::null_mut()) };
        let n = usize::try_from(count).map_err(|_| ResidencyRefused::of(count))?;
        let (mut bytes, mut resident) = (vec![0u64; n], vec![false; n]);
        // SAFETY: as above; both arrays hold `count` entries and the fork writes at most `count`, under the same lock.
        let said = unsafe { sys::llama_persona_pages(native.0.as_ptr(), count, bytes.as_mut_ptr(), resident.as_mut_ptr()) };
        if said < 0 {
            return Err(ResidencyRefused::of(said));
        }
        Ok(bytes.into_iter().zip(resident).map(|(bytes, resident)| Page { bytes, resident }).collect())
    }

    /// Her pages in `run` made resident or let go; how many changed. Letting a bound mind's go is refused: a step reads
    /// her.
    pub fn set_pages(&self, run: PageRun, resident: bool) -> Result<u32, ResidencyRefused> {
        let held = self.0.lock();
        let Some(native) = held.as_ref() else { return Err(ResidencyRefused::Gone) };
        let (first, count) = (i32::try_from(run.first), i32::try_from(run.count));
        let (Ok(first), Ok(count)) = (first, count) else { return Err(ResidencyRefused::Range) };
        // SAFETY: her persona is live while the lock holds `Some`; her moves and her free take the same lock.
        let changed = unsafe { sys::llama_persona_set_pages_resident(native.0.as_ptr(), first, count, resident) };
        u32::try_from(changed).map_err(|_| ResidencyRefused::of(changed))
    }

    /// The device her storage is paged on: its working set and what it has allocated now. `None` where her storage is
    /// not paged on a device that says, or once her blocks are freed.
    pub fn device_memory(&self) -> Option<DeviceMemory> {
        let held = self.0.lock();
        let native = held.as_ref()?;
        let (mut working_set, mut allocated) = (0usize, 0usize);
        // SAFETY: as in `set_resident`; the fork writes both out-parameters only when it answers.
        let said = unsafe { sys::llama_persona_device_memory(native.0.as_ptr(), &mut working_set, &mut allocated) };
        said.then_some(DeviceMemory { working_set, allocated })
    }
}

// The blocks are plain host memory owned by this handle; the engine owner moves them between
// threads only with the context they belong to.
unsafe impl Send for PersonaBlocks {}

impl PersonaBlocks {
    /// One persona for `ctx`'s memory, made for `owner`: her blocks empty, her token history empty and
    /// sized by nothing. `None` when that memory has no persona move.
    pub fn new(ctx: &mut Context<'_>, owner: PersonaOwner) -> Option<Self> {
        // SAFETY: `ctx` is a live context; the fork returns an owned persona or NULL.
        NonNull::new(unsafe { sys::llama_persona_init(ctx.as_ptr(), owner.persona, owner.epoch) })
            .map(|ptr| Self { ptr, residency: Arc::new(Mutex::new(Some(Native(ptr)))) })
    }

    /// Grow her history by `tokens` ids and `receipts` appends, keeping what she holds. Her owner
    /// calls it ahead of need, between acts, never inside one; an append on the hot path only writes.
    pub fn grow(&mut self, tokens: usize, receipts: usize) -> Result<(), PersonaRefusal> {
        // SAFETY: `self.ptr` is live for this handle.
        status(unsafe { sys::llama_persona_grow_tokens(self.ptr.as_ptr(), tokens, receipts) })
    }

    /// Give back the room she does not hold as she cools; nothing she holds is dropped.
    pub fn shrink(&mut self) -> Result<(), PersonaRefusal> {
        // SAFETY: `self.ptr` is live for this handle.
        status(unsafe { sys::llama_persona_shrink_tokens(self.ptr.as_ptr()) })
    }

    /// Move sequence `seq`'s state out of `ctx` into these blocks; her stream is left empty.
    pub fn save(&mut self, ctx: &mut Context<'_>, seq: i32) -> Result<(), PersonaRefusal> {
        let _moving = self.residency.lock(); // her storage changes hands: no residency change meanwhile
        // SAFETY: both pointers are live; the fork validates before writing and refuses whole.
        status(unsafe { sys::llama_persona_save(ctx.as_ptr(), seq, self.ptr.as_ptr()) })
    }

    /// The bytes her lived routing holds while she is not bound: hers, charged to her (0 while bound or before she served).
    pub fn routing_bytes(&self) -> usize {
        // SAFETY: `self.ptr` is live for this handle; the fork only reads her routing's size.
        unsafe { sys::llama_persona_routing_bytes(self.ptr.as_ptr()) }
    }

    /// The bytes of her storage the device has wrapped (her reached pages): what her residency pins.
    pub fn reached_bytes(&self) -> usize {
        // SAFETY: `self.ptr` is live for this handle; the fork only sums her pages' sizes.
        unsafe { sys::llama_persona_reached_bytes(self.ptr.as_ptr()) }
    }

    /// Her residency, for the memory owner's worker.
    pub fn residency(&self) -> ResidencyHandle {
        ResidencyHandle(Arc::clone(&self.residency))
    }

    /// What her last save or load copied.
    pub fn last_move(&self) -> MoveReceipt {
        // SAFETY: `self.ptr` is live for this handle; the fork only reads her blocks' receipt.
        let r = unsafe { sys::llama_persona_last_move(self.ptr.as_ptr()) };
        MoveReceipt { kv_bytes: r.kv_bytes, rs_bytes: r.rs_bytes, kept_rows: r.kept_rows, waited: r.waited, move_id: r.move_ }
    }

    /// Her earlier moves whose copies have landed, oldest first, into `out`, read without waiting; returns how many.
    /// The rest stay for the next call.
    pub fn take_landed(&self, out: &mut [MoveTime]) -> usize {
        let mut raw = [sys::llama_persona_move_time_receipt { move_: 0, out: false, device_us: 0, legs: 0, timed: false }; 8];
        let cap = out.len().min(raw.len());
        // SAFETY: `self.ptr` is live; the fork writes at most `cap` receipts into `raw`.
        let n = unsafe { sys::llama_persona_take_move_times(self.ptr.as_ptr(), raw.as_mut_ptr(), cap) };
        for (slot, r) in out.iter_mut().zip(&raw[..n]) {
            let direction = if r.out { MoveDirection::Out } else { MoveDirection::In };
            *slot = MoveTime { move_id: r.move_, direction, device_us: r.device_us, legs: r.legs, timed: r.timed };
        }
        n
    }

    /// Bind these blocks into `ctx` as sequence `seq`, in an empty stream the memory chooses (the
    /// caller never numbers streams); `no_empty_stream` when none is empty. The caller names the
    /// owner the transfer is FOR: blocks stamped for another persona, or for another epoch of her (a
    /// stale generation), are refused before the fork is asked, so a wrong but intact handle never
    /// binds and the destination is untouched (Codex on #6132; the fork checks only that a handle's
    /// blocks match the handle itself).
    pub fn bind(&mut self, ctx: &mut Context<'_>, seq: i32, expected: PersonaOwner) -> Result<(), BindRefusal> {
        owner_matches(self.owner(), expected)?;
        let _moving = self.residency.lock(); // her storage changes hands: no residency change meanwhile
        // SAFETY: both pointers are live; the fork validates before writing and refuses whole.
        status(unsafe { sys::llama_persona_bind(ctx.as_ptr(), seq, self.ptr.as_ptr()) }).map_err(BindRefusal::Native)
    }

    /// Whether her KV storage can be memory the caller owns (the KV device wraps host memory).
    pub fn storage_viewable(ctx: &mut Context<'_>) -> bool {
        // SAFETY: `ctx` is a live context; the fork only reads its layout and device.
        unsafe { sys::llama_persona_storage_viewable(ctx.as_ptr()) }
    }

    /// Bind blocks that have never been saved (no owner stamp yet) as sequence `seq`: a new mind whose
    /// storage is her own decodes straight into it from her first token. Blocks that carry an owner go
    /// through [`Self::bind`], whose owner check this never bypasses.
    pub fn bind_fresh(&mut self, ctx: &mut Context<'_>, seq: i32) -> Result<(), BindRefusal> {
        if let Some(held) = self.owner() {
            return Err(BindRefusal::NotFresh { held });
        }
        let _moving = self.residency.lock(); // her storage changes hands: no residency change meanwhile
        // SAFETY: both pointers are live; the fork validates before writing and refuses whole.
        status(unsafe { sys::llama_persona_bind(ctx.as_ptr(), seq, self.ptr.as_ptr()) }).map_err(BindRefusal::Native)
    }

    /// Bytes one mind's KV storage takes on `ctx`; 0 when its memory has no storage a stream can view
    /// (UNIFIED-PAGING.md, slice 2).
    pub fn storage_bytes(ctx: &mut Context<'_>) -> usize {
        // SAFETY: `ctx` is a live context; the fork only reads its layout.
        unsafe { sys::llama_persona_storage_bytes(ctx.as_ptr()) }
    }

    /// The rows of one page of a mind's storage on `ctx`, where the device wraps it a page at a time as her rows reach
    /// each page (a bind makes whole pages resident); `None` where her storage is wrapped whole.
    pub fn page_rows(ctx: &mut Context<'_>) -> Option<std::num::NonZeroU32> {
        // SAFETY: `ctx` is a live context; the fork only reads its layout.
        std::num::NonZeroU32::new(unsafe { sys::llama_persona_page_rows(ctx.as_ptr()) })
    }

    /// Say the rows one mind's storage holds in a unified pool. A pool's stream is every mind's cells together,
    /// so its width is no mind's: the owner of the node's memory sets this from what each mind needs and sets it
    /// again when that changes. [`Self::storage_bytes`] and [`Self::attach_storage`] read it, and storage already
    /// attached keeps the rows it was built with. Until it is set a pool has no storage.
    pub fn set_pool_rows(ctx: &mut Context<'_>, rows: u32) -> Result<(), PoolRowsRefused> {
        // SAFETY: `ctx` is a live context; the fork checks its layout and the rows against the pool's cells.
        if unsafe { sys::llama_persona_pool_set_rows(ctx.as_ptr(), rows) } {
            Ok(())
        } else {
            Err(PoolRowsRefused { rows })
        }
    }

    /// Say how many minds one step carries in a unified pool, after [`Self::set_pool_rows`]. The engine reserves
    /// its worst-case graph for that many minds, each at her rows, and refuses a batch carrying more before it
    /// computes anything. The owner of that number says it again whenever it changes.
    pub fn set_pool_minds(ctx: &mut Context<'_>, minds: u32) -> Result<(), PoolMindsRefused> {
        // SAFETY: `ctx` is a live context; the fork checks the number against its sequences and its rows.
        if unsafe { sys::llama_persona_pool_set_minds(ctx.as_ptr(), minds) } {
            Ok(())
        } else {
            Err(PoolMindsRefused { minds })
        }
    }

    /// The cells of a unified pool no sequence holds now; 0 where each sequence has a stream of its own. What the
    /// pool's owner reads before it brings a mind's rows in, so it puts another mind's out first when hers need
    /// more and a load is never answered `no_free_cell` (UNIFIED-PAGING.md, the pager makes room).
    pub fn pool_free_cells(ctx: &mut Context<'_>) -> u32 {
        // SAFETY: `ctx` is a live context; the fork only counts its cells.
        unsafe { sys::llama_persona_pool_free_cells(ctx.as_ptr()) }
    }

    /// Build her KV storage over `memory..memory+len`, once, before her first bind: from then on binding
    /// her points the stream at it and saving her points it away, and no byte of KV is copied.
    /// `unsupported` where a KV device cannot wrap host memory; `layout_mismatch` when `len` is short.
    ///
    /// # Safety
    /// `memory..memory+len` must stay valid, and be written by nothing but the fork, for as long as
    /// these blocks live: the owner holds the memory beside the blocks and drops the blocks first.
    pub unsafe fn attach_storage(&mut self, ctx: &mut Context<'_>, memory: NonNull<u8>, len: usize) -> Result<(), PersonaRefusal> {
        // SAFETY: both pointers are live; the caller keeps `memory` valid for the blocks' life.
        status(unsafe { sys::llama_persona_storage_attach(ctx.as_ptr(), self.ptr.as_ptr(), memory.as_ptr().cast(), len) })
    }

    /// Write her record to `path` (through `<path>.tmp` and a rename, so a crash never leaves a torn
    /// file that reads as hers), stamped with the stop's `generation`. Where her storage is attached
    /// (her mapped file) her attention rows are already in it, so the record names the storage's bytes
    /// and holds none of them; otherwise it holds her raw rows (UNIFIED-PAGING slice 2). The caller
    /// makes it durable ([`continuum_host`]'s fence) before naming it in a manifest.
    pub fn write_file(&self, path: &std::path::Path, generation: u64) -> Result<(), PersonaRefusal> {
        let path = path_c(path)?;
        // SAFETY: `self.ptr` is live; the fork only reads her blocks and writes the file.
        file_status(unsafe { sys::llama_persona_write_file(self.ptr.as_ptr(), path.as_ptr(), generation) }, self.ptr)
    }

    /// Check the record against fresh blocks and this context before opening the KV mapping.
    /// The native storage owner retains its physical plane spacing for the following attach.
    pub fn file_storage(&mut self, ctx: &mut Context<'_>, path: &std::path::Path, generation: u64) -> Result<usize, PersonaRefusal> {
        let path = path_c(path)?;
        let mut bytes = 0;
        // SAFETY: both handles live for this call. The output is written synchronously.
        let rc = unsafe { sys::llama_persona_file_storage(ctx.as_ptr(), self.ptr.as_ptr(), path.as_ptr(), generation, &mut bytes) };
        file_status(rc, self.ptr).map_err(|refusal| PersonaRefusal { record: record_refusal(self.ptr), ..refusal })?;
        Ok(bytes)
    }

    /// Fill these blocks (made by [`Self::new`] for the same owner on a context of the same layout)
    /// from her record of `generation`; bind her afterwards as after a save. A record whose rows are in
    /// storage takes only storage attached at exactly its bytes, so attach her file first. A record of
    /// another owner, epoch, generation or memory layout is refused and leaves these blocks as they
    /// were. A format-1 record (rows inside, no generation) is read as one holding her rows.
    pub fn read_file(&mut self, path: &std::path::Path, generation: u64) -> Result<(), PersonaRefusal> {
        let path = path_c(path)?;
        // SAFETY: `self.ptr` is live; the fork checks the whole record before committing anything.
        // only this read sets the reason: any other file call would carry an earlier read's
        file_status(unsafe { sys::llama_persona_read_file(self.ptr.as_ptr(), path.as_ptr(), generation) }, self.ptr)
            .map_err(|refusal| PersonaRefusal { record: record_refusal(self.ptr), ..refusal })
    }

    /// The owner stamped by the last completed save; `None` before one.
    pub fn owner(&self) -> Option<PersonaOwner> {
        let (mut persona, mut epoch) = (0u64, 0u64);
        // SAFETY: `self.ptr` is live; the out pointers are valid locals.
        unsafe { sys::llama_persona_owner(self.ptr.as_ptr(), &mut persona, &mut epoch) }
            .then_some(PersonaOwner { persona, epoch })
    }

    /// Her token history as held; empty until her first append.
    pub fn tokens(&self) -> &[i32] {
        let mut n = 0u64;
        // SAFETY: the fork returns her history's buffer and its frontier (or NULL and 0); the
        // buffer lives as long as this handle and only an append through `&mut self` changes it.
        let ptr = unsafe { sys::llama_persona_token_ids(self.ptr.as_ptr(), &mut n) };
        match (NonNull::new(ptr as *mut i32), usize::try_from(n)) {
            (Some(ptr), Ok(len)) => unsafe { std::slice::from_raw_parts(ptr.as_ptr(), len) },
            _ => &[],
        }
    }
}

impl Drop for PersonaBlocks {
    fn drop(&mut self) {
        let mut held = self.residency.lock();
        held.take(); // the pager's handle answers `Gone` from here
        // SAFETY: owned since `new`; freed exactly once here, under her residency lock.
        unsafe { sys::llama_persona_free(self.ptr.as_ptr()) }
    }
}

/// What [`PersonaCheckpoint::take_into`] left in the caller's memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    /// Every recurrent tensor's rows: the bytes are her kept point's and are committed.
    Rows,
    /// She holds no recurrent state: nothing was written, and the bytes go back to their slab.
    Stateless,
}

/// A bound mind's state at one of her positions, taken WITHOUT moving her (the fork's
/// `llama_persona_checkpoint_*`, CONTINUUM-ENGINE 4.15): her recurrent rows are copied out; her
/// attention KV stays in place. [`Self::rewind`] writes the rows back and cuts what she holds past
/// [`Self::pos`], so her next decode continues from the boundary instead of re-prefilling from zero.
/// Its buffers are reused take after take; one checkpoint rewinds any number of times.
pub struct PersonaCheckpoint {
    ptr: NonNull<sys::llama_persona_checkpoint>,
}

// Plain host memory owned by this handle; the engine owner moves it between threads only with the
// context it belongs to.
unsafe impl Send for PersonaCheckpoint {}

/// A taken checkpoint's header: whose it is, the recurrent layout it was taken under, where she was, and every
/// recurrent field a rewind checks (the fork's `llama_persona_checkpoint_header`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointHeader {
    pub owner: PersonaOwner,
    pub layout: u64,
    pub pos: i32,
    pub rs_pos: i32,
    pub rs_idx: u32,
    pub rs_pend: u32,
    pub rs_max: u32,
    pub has_state: bool,
}

impl PersonaCheckpoint {
    /// An empty checkpoint (nothing taken). `None` when the allocation failed.
    pub fn new() -> Option<Self> {
        // SAFETY: the fork returns an owned checkpoint or NULL.
        NonNull::new(unsafe { sys::llama_persona_checkpoint_init() }).map(|ptr| Self { ptr })
    }

    /// Take sequence `seq`'s state at her current position. A refusal leaves no checkpoint (a later
    /// rewind refuses), never a stale one.
    pub fn take(&mut self, ctx: &mut Context<'_>, seq: i32, owner: PersonaOwner) -> Result<(), PersonaRefusal> {
        // SAFETY: both pointers are live; the fork reserves before copying and refuses whole.
        status(unsafe { sys::llama_persona_checkpoint_take(ctx.as_ptr(), seq, owner.persona, owner.epoch, self.ptr.as_ptr()) })
    }

    /// The alignment [`Self::take_into`] needs of its destination (the fork's `persona_kept_align`).
    pub const ROWS_ALIGN: usize = 64;

    /// The exact bytes [`Self::take_into`] writes for this context: every recurrent tensor's rows, each at a
    /// 64-byte boundary. Zero for a memory that keeps no recurrent rows.
    pub fn rows_bytes(ctx: &mut Context<'_>) -> usize {
        // SAFETY: the context is live; the fork reads its memory's layout only.
        unsafe { sys::llama_persona_checkpoint_rows_bytes(ctx.as_ptr()) }
    }

    /// Take sequence `seq`'s state with her rows written straight into `dst` (an extent of her slab, UNIFIED-PAGING
    /// "A kept point is a block") in place of buffers of this handle's own: `dst` is [`Self::rows_bytes`] long and
    /// 64-byte aligned. The handle keeps her header and no pointer into `dst`. A refusal leaves no checkpoint and
    /// `dst` not to be kept.
    pub fn take_into(&mut self, ctx: &mut Context<'_>, seq: i32, owner: PersonaOwner, dst: &mut [u8]) -> Result<Kept, PersonaRefusal> {
        let mut written = 0usize;
        // SAFETY: the pointers are live and `dst` is this call's alone for its length; the fork views it only until
        // it returns, and reports rows written only once every tensor's rows lie in it.
        status(unsafe {
            sys::llama_persona_checkpoint_take_into(ctx.as_ptr(), seq, owner.persona, owner.epoch, self.ptr.as_ptr(), dst.as_mut_ptr(), dst.len(), &mut written)
        })?;
        Ok(if written == dst.len() && written > 0 { Kept::Rows } else { Kept::Stateless })
    }

    /// Put sequence `seq` back at [`Self::pos`], reading her rows from `src`: the bytes [`Self::take_into`] wrote,
    /// held in place by the caller for this call. A refusal leaves her exactly as she was.
    pub fn rewind_from(&mut self, ctx: &mut Context<'_>, seq: i32, owner: PersonaOwner, src: &[u8]) -> Result<(), PersonaRefusal> {
        // SAFETY: the pointers are live; the fork reads `src` only until it returns and checks before writing.
        status(unsafe {
            sys::llama_persona_checkpoint_rewind_from(ctx.as_ptr(), seq, owner.persona, owner.epoch, self.ptr.as_ptr(), src.as_ptr(), src.len())
        })
    }

    /// Put sequence `seq` back at [`Self::pos`]: what she holds past it is cut. A refusal (nothing
    /// taken, or a checkpoint ahead of what she holds) leaves her exactly as she was.
    pub fn rewind(&self, ctx: &mut Context<'_>, seq: i32, owner: PersonaOwner) -> Result<(), PersonaRefusal> {
        // SAFETY: both pointers are live; the fork checks before writing and refuses whole.
        status(unsafe { sys::llama_persona_checkpoint_rewind(ctx.as_ptr(), seq, owner.persona, owner.epoch, self.ptr.as_ptr()) })
    }

    /// Like [`Self::share`], with the recurrent rows that went with this kept
    /// checkpoint. The caller verifies the saved header, owner and row digest
    /// together. The fork checks alignment and exact length before borrowing.
    pub fn share_from(&mut self, ctx: &mut Context<'_>, donor: i32, her: i32, rows: &[u8]) -> Result<(), PersonaRefusal> {
        // SAFETY: exclusive access to the checkpoint while the fork binds and
        // unbinds the borrowed slice. It finishes reading before returning.
        status(unsafe { sys::llama_persona_share_from(ctx.as_ptr(), donor, her, self.ptr.as_ptr(), rows.as_ptr(), rows.len()) })
    }

    /// Sequence `her`, holding nothing, takes sequence `donor`'s state as it stood at this checkpoint, which the donor
    /// took and whose cells she still holds uncut: the attention cells up to it by reference (no byte is copied) and
    /// its recurrent rows in a cell of her own, so she stands at [`Self::pos`] however far past it the donor is. One
    /// pool only ([`KvLayout::Pool`](super::KvLayout)). The checkpoint's owner is not checked: whose prefix she may
    /// read is the caller's decision. A refusal changes nothing.
    pub fn share(&self, ctx: &mut Context<'_>, donor: i32, her: i32) -> Result<(), PersonaRefusal> {
        // SAFETY: both pointers are live; the fork checks everything before writing and refuses whole.
        status(unsafe { sys::llama_persona_share(ctx.as_ptr(), donor, her, self.ptr.as_ptr()) })
    }

    /// Her last position the checkpoint holds through; `None` when nothing is taken.
    pub fn pos(&self) -> Option<u32> {
        // SAFETY: `self.ptr` is live for this handle.
        u32::try_from(unsafe { sys::llama_persona_checkpoint_pos(self.ptr.as_ptr()) }).ok()
    }

    /// What it says of itself, by value; `None` when nothing is taken. The same from the handle that took it and
    /// from one read back from its file, so a kept point's rows are bound to it by a digest over these values.
    pub fn header(&self) -> Option<CheckpointHeader> {
        let mut out = sys::llama_persona_checkpoint_header { persona: 0, epoch: 0, layout: 0, pos: 0, rs_pos: 0, rs_idx: 0, rs_pend: 0, rs_max: 0, has_state: false };
        // SAFETY: `self.ptr` is live for this handle and `out` is a whole struct the fork fills or leaves.
        let said = unsafe { sys::llama_persona_checkpoint_header_of(self.ptr.as_ptr(), &mut out) };
        status(said).ok().map(|()| CheckpointHeader {
            owner: PersonaOwner { persona: out.persona, epoch: out.epoch },
            layout: out.layout,
            pos: out.pos,
            rs_pos: out.rs_pos,
            rs_idx: out.rs_idx,
            rs_pend: out.rs_pend,
            rs_max: out.rs_max,
            has_state: out.has_state,
        })
    }

    /// The bytes it holds (her recurrent rows): what the footprint registry is told.
    pub fn bytes(&self) -> usize {
        // SAFETY: `self.ptr` is live for this handle.
        unsafe { sys::llama_persona_checkpoint_bytes(self.ptr.as_ptr()) }
    }

    /// Write it to `path` beside her record of the stop's `generation` (through `<path>.tmp` and a
    /// rename), with the parked `blocks` it is still valid against: her owner, the cells it was taken
    /// from, uncut at or below it since. Anything else is refused and nothing is written. The caller
    /// makes it durable before naming it in a manifest.
    pub fn write_file(&self, blocks: &PersonaBlocks, path: &std::path::Path, generation: u64) -> Result<(), PersonaRefusal> {
        let path = path_c(path)?;
        // SAFETY: both pointers are live; the fork only reads them and writes the file.
        file_status(unsafe { sys::llama_persona_checkpoint_write_file(blocks.ptr.as_ptr(), self.ptr.as_ptr(), path.as_ptr(), generation) }, blocks.ptr)
    }

    /// Fill it from `path`, written by the stop of `generation`, for `blocks` already read back from
    /// her record of that generation: checked against them, then bound to their restored cells, so it
    /// rewinds as one taken before the stop. A refusal leaves nothing taken.
    pub fn read_file(&mut self, blocks: &mut PersonaBlocks, path: &std::path::Path, generation: u64) -> Result<(), PersonaRefusal> {
        let path = path_c(path)?;
        // SAFETY: both pointers are live; the fork checks the whole file before committing anything.
        file_status(unsafe { sys::llama_persona_checkpoint_read_file(blocks.ptr.as_ptr(), path.as_ptr(), generation, self.ptr.as_ptr()) }, blocks.ptr)
    }

    /// [`Self::read_file`] with her rows landed in `dst` (an extent of her slab) in place of buffers of this handle's
    /// own: `dst` is [`Self::rows_bytes`] long and 64-byte aligned, and receives from the file exactly what
    /// [`Self::take_into`] would have written. [`Kept::Rows`] when they landed and the handle holds her header alone;
    /// [`Kept::Stateless`] when none landed (a header alone, a point with no recurrent state, or a file of the first
    /// record format, whose rows the handle then holds itself): the handle is exactly as the plain read leaves it
    /// and `dst` was not written. A refusal leaves nothing taken and `dst` not
    /// to be kept: her header is published only after her last row is read.
    pub fn read_file_into(&mut self, blocks: &mut PersonaBlocks, path: &std::path::Path, generation: u64, dst: &mut [u8]) -> Result<Kept, PersonaRefusal> {
        let path = path_c(path)?;
        let mut written = 0usize;
        // SAFETY: the pointers are live and `dst` is this call's alone for its length; the fork writes only within it
        // and checks the whole header before a byte lands.
        file_status(
            unsafe { sys::llama_persona_checkpoint_read_file_into(blocks.ptr.as_ptr(), path.as_ptr(), generation, self.ptr.as_ptr(), dst.as_mut_ptr(), dst.len(), &mut written) },
            blocks.ptr,
        )?;
        Ok(if written == dst.len() && written > 0 { Kept::Rows } else { Kept::Stateless })
    }
}

impl Drop for PersonaCheckpoint {
    fn drop(&mut self) {
        // SAFETY: owned since `new`; freed exactly once here.
        unsafe { sys::llama_persona_checkpoint_free(self.ptr.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HER: PersonaOwner = PersonaOwner { persona: 7, epoch: 3 };

    // what this catches (Codex on #6132): two intact handles at one reusable sequence. The bind of
    // the wrong one, or of a stale epoch of the right one, is refused before the fork is asked.
    #[test]
    fn only_the_expected_owner_and_epoch_bind() {
        assert_eq!(owner_matches(Some(HER), HER), Ok(()));
        let other = PersonaOwner { persona: 8, epoch: 3 };
        assert_eq!(owner_matches(Some(other), HER), Err(BindRefusal::WrongOwner { expected: HER, held: Some(other) }));
        let stale = PersonaOwner { persona: 7, epoch: 2 };
        assert_eq!(owner_matches(Some(stale), HER), Err(BindRefusal::WrongOwner { expected: HER, held: Some(stale) }));
        assert_eq!(owner_matches(None, HER), Err(BindRefusal::WrongOwner { expected: HER, held: None }));
    }
}
