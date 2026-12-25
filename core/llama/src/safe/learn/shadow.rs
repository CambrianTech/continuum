//! A shadow's life outside a reply (IN-PROCESS-LEARNING.md, L2): written fresh, measured before any
//! byte of it is allocated, and saved as a generation. Measurement is native code's own: what it
//! reports is what it would allocate, row by row, so the memory owner leases exactly that.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::num::NonZeroU32;
use std::path::Path;

use super::{shadow_params, Learner, LearnRefusal, MemoryRole, MemoryRow, Shadow};
use crate::safe::{LoraAdapter, Model};
use crate::sys;

/// One measured row as the boundary hands it (`learn_boundary.cpp`): `role` is null for an adapter's
/// weights.
#[repr(C)]
struct Row {
    device: *const c_char,
    buffer_type: *const c_char,
    role: *const c_char,
    bytes: usize,
    host: bool,
}

/// Where measured rows go: the one callback and the [`Measured`] it fills.
#[repr(C)]
struct Sink {
    row: unsafe extern "C" fn(row: *const Row, data: *mut c_void),
    data: *mut c_void,
}

/// What a throw said, for one call (`learn_boundary.h` `continuum_thrown`): native code copies it here while the
/// exception lives, so this call reads its own, never one a previous call left. The text stays on this node (its
/// log); a refusal carries only [`Throw`].
#[repr(C)]
struct Thrown {
    text: [c_char; 256],
    len: usize,
    truncated: bool,
    kind: c_int,
}

impl Thrown {
    fn new() -> Self {
        Self { text: [0; 256], len: 0, truncated: false, kind: 0 }
    }

    /// The text native code copied: `len` bytes, which it keeps within the buffer.
    fn text(&self) -> Vec<u8> {
        self.text.iter().take(self.len).map(|c| c.to_ne_bytes()[0]).collect()
    }

    /// The throw as a refusal may carry it, its text written to this node's own log under the same fingerprint: a
    /// tracing warning with no probe class, so neither the probe ledger nor `debug/probes` streams carry it. The log's
    /// writer is the node's (the core's is non-blocking, `tracing_init.rs`), never this thread's stderr, which stalled
    /// the engine thread that called native code whenever its pipe was full (Codex on #6511, card 09c48e30). The line is
    /// one line whatever the text holds (control characters escaped). Whether the line persists is the log's (its
    /// filters, a lossy queue, the disk), so the refusal says only that the warning was handed over, never that it is kept.
    fn exported(&self, step: &'static str) -> Throw {
        let text = self.text();
        let kind = ThrowKind::of(self.kind);
        let fingerprint = fnv1a(&text);
        let cut = if self.truncated { " (cut at its buffer)" } else { "" };
        let said = String::from_utf8_lossy(&text);
        tracing::warn!("[learn boundary] {step} threw {kind:?} #{fingerprint:08x}{cut}: {}", said.escape_debug());
        Throw { kind, fingerprint }
    }
}

/// A std::exception's family (`learn_boundary.h` `continuum_thrown_kind`): the standard's hierarchy, the same on
/// every compiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThrowKind {
    OutOfRange,
    Length,
    InvalidArgument,
    Domain,
    Logic,
    System,
    Range,
    Overflow,
    Underflow,
    Runtime,
    /// A std::exception of none of the families above.
    Other,
    /// A family number the boundary and this crate disagree on.
    Unknown(c_int),
}

impl ThrowKind {
    fn of(kind: c_int) -> Self {
        match kind {
            0 => Self::Other,
            1 => Self::OutOfRange,
            2 => Self::Length,
            3 => Self::InvalidArgument,
            4 => Self::Domain,
            5 => Self::Logic,
            6 => Self::System,
            7 => Self::Range,
            8 => Self::Overflow,
            9 => Self::Underflow,
            10 => Self::Runtime,
            other => Self::Unknown(other),
        }
    }
}

/// What a refusal says of a throw: its family and a fingerprint of its text, which finds the text in the node's log
/// and tells a repeat from a new failure. Never the text: it can name any path on any OS (Codex on #6511).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Throw {
    pub(crate) kind: ThrowKind,
    pub(crate) fingerprint: u32,
}

/// FNV-1a over `bytes`: a stable 32-bit name for a text, not a secret.
fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5_u32, |hash, byte| (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193))
}

/// A fresh shadow's geometry as the boundary takes it.
#[repr(C)]
struct Fresh {
    rank: i32,
    alpha: f32,
    targets: *const c_char,
    seed: u32,
    top_layers: i32,
    /// where the adapter is written; empty to measure only
    path: *const c_char,
}

/// Where a shadow's optimizer state is written, and the binding it is written under.
#[repr(C)]
struct ShadowFile {
    path: *const c_char,
    binding: *const c_char,
}

extern "C" {
    fn continuum_lora_write_fresh(model: *const sys::llama_model, fresh: *const Fresh, sink: *const Sink, thrown: *mut Thrown) -> c_int;
    fn continuum_adapter_file_finite(path: *const c_char, thrown: *mut Thrown) -> c_int;
    fn continuum_adapter_measure(model: *mut sys::llama_model, path: *const c_char, sink: *const Sink, thrown: *mut Thrown) -> c_int;
    fn continuum_opt_learn_cost(ctx: *mut sys::llama_context, params: sys::llama_opt_params, tile: u32, reply: u32, lesson: u32, sink: *const Sink, thrown: *mut Thrown) -> c_int;
    fn continuum_opt_in_place_cost(ctx: *mut sys::llama_context, params: sys::llama_opt_params, rows: u32, context: u32, sink: *const Sink, thrown: *mut Thrown) -> c_int;
    fn continuum_opt_shadow_state_write_path(ctx: *mut sys::llama_context, shadow: *const sys::llama_adapter_lora, file: *const ShadowFile, thrown: *mut Thrown) -> c_int;
}

/// What a boundary call answered. A failure is not an answer: [`call`] returns it as the `Err` it is, with the reason
/// native code gave for THIS call, so no caller can read an outcome without handling its failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Done,
    /// Native code refused: the caller names why (its own failure string, read now, is this call's).
    Refused,
    NoMemory,
    /// A std::exception: its family and fingerprint ([`Throw`]).
    Threw(Throw),
    /// A throw that was not a std::exception: there is no text to carry.
    ThrewForeign,
    /// A code this crate does not know: the boundary and this crate disagree.
    Unknown(c_int),
}

impl Native {
    /// Run one boundary call, handed this call's own [`Thrown`], and read what it did.
    fn call(step: &'static str, boundary: impl FnOnce(*mut Thrown) -> c_int) -> Self {
        let mut thrown = Thrown::new();
        match boundary(&mut thrown) {
            0 => Self::Done,
            1 => Self::Refused,
            2 => Self::NoMemory,
            3 => Self::Threw(thrown.exported(step)),
            4 => Self::ThrewForeign,
            other => Self::Unknown(other),
        }
    }

    /// The refusal a native failure is, by `step`'s name; `None` for a call that ran or refused (a
    /// refusal's reason is native code's own, current for this call).
    pub(crate) fn failed(self, step: &'static str) -> Option<LearnRefusal> {
        let message = match self {
            Self::Done | Self::Refused => return None,
            Self::NoMemory => "native code could not allocate what it needed: the step is refused and the core keeps running".to_owned(),
            Self::Threw(throw) => format!(
                "native code threw a {:?} exception (#{:08x}, its text handed to this node's log as a warning under that fingerprint): the step is refused and the core keeps running",
                throw.kind, throw.fingerprint
            ),
            Self::ThrewForeign => "native code threw something that is not a std::exception, so it carries no text: the step is refused and the core keeps running".to_owned(),
            Self::Unknown(code) => format!("native code returned outcome {code}, which this crate does not know"),
        };
        Some(LearnRefusal { step, message })
    }
}

/// What a shadow learning a reply would hold, by owner: the optimizer's own state (static for the
/// shadow's life, leased with her seat) and the shared workspace the reply needs while it learns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowMeasure {
    pub optimizer: Vec<MemoryRow>,
    pub workspace: Vec<MemoryRow>,
}

/// A fresh shadow's geometry: the targets it adapts and how.
#[derive(Debug, Clone, PartialEq)]
pub struct FreshGeometry<'a> {
    pub rank: u32,
    pub alpha: f32,
    pub targets: &'a [String],
    pub seed: u32,
    /// Adapt only the last `top_layers` blocks; 0 is every block.
    pub top_layers: u32,
}

fn c_path(path: &Path, step: &'static str) -> Result<CString, LearnRefusal> {
    CString::new(path.to_string_lossy().as_bytes()).map_err(|_| LearnRefusal { step, message: format!("a path with a NUL: {}", path.display()) })
}

fn text(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    // SAFETY: a NUL-terminated name native code owns for the call.
    unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
}

/// What one measurement reported: its typed rows, and any role this boundary cannot name.
#[derive(Default)]
struct Measured {
    rows: Vec<MemoryRow>,
    unknown: Vec<String>,
    /// Rows native code reported that could not be recorded (recording one panicked): the measurement is partial.
    lost: u32,
}

impl Measured {
    /// Measure through `measure`, handed the sink that fills this: the rows; `refused` when native
    /// code refused; or a refusal naming the roles nobody can lease against.
    fn through(step: &'static str, measure: impl FnOnce(*const Sink, *mut Thrown) -> c_int, refused: impl FnOnce() -> LearnRefusal) -> Result<Vec<MemoryRow>, LearnRefusal> {
        let mut measured = Measured::default();
        let sink = Sink { row: measured_row, data: std::ptr::from_mut(&mut measured).cast() };
        let native = Native::call(step, |thrown| measure(&sink, thrown));
        if let Some(failed) = native.failed(step) {
            return Err(failed); // the rows measured before the failure are dropped with `measured`
        }
        if native == Native::Refused {
            return Err(refused());
        }
        if measured.lost > 0 {
            return Err(LearnRefusal { step, message: format!("{} measured rows could not be recorded: a partial measurement is refused", measured.lost) });
        }
        if measured.unknown.is_empty() {
            return Ok(measured.rows);
        }
        Err(LearnRefusal { step, message: format!("native code measured roles this crate cannot name: {:?}", measured.unknown) })
    }
}

/// Where native code says why THIS call failed (`learn_boundary.cpp` `continuum_said`): the [`Option<String>`] the
/// call's own [`call`] reads when it returns. A panic here cannot unwind into C++: it is caught and said as the reason.
#[repr(C)]
struct Said {
    text: unsafe extern "C" fn(text: *const c_char, data: *mut c_void),
    data: *mut c_void,
}

/// One boundary call's channels back to Rust (`learn_boundary.cpp` `continuum_call`): where measured rows go (null for
/// a call that measures nothing) and where its failure is said.
#[repr(C)]
struct Channels {
    sink: *const Sink,
    said: Said,
}

/// An optimizer state file as the boundary takes it (`continuum_state_file`): where, and the identity it is bound to.
#[repr(C)]
struct StateFile {
    path: *const c_char,
    binding: *const c_char,
}

unsafe extern "C" fn said_text(said: *const c_char, data: *mut c_void) {
    // SAFETY: the text is native code's for the call; the Option lives in `call`'s frame for the synchronous call.
    let read = std::panic::catch_unwind(|| text(said));
    let reason = match read {
        Ok(reason) => reason,
        Err(_panic) => "native code threw, and its reason could not be read".to_owned(),
    };
    *unsafe { &mut *data.cast::<Option<String>>() } = Some(reason);
}

unsafe extern "C" fn measured_row(row: *const Row, data: *mut c_void) {
    // SAFETY: the row and the Measured live for the synchronous call that handed them over.
    let measured = data.cast::<Measured>();
    let recorded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (row, measured) = unsafe { (&*row, &mut *measured) };
        let role = if row.role.is_null() { Some(MemoryRole::Weights) } else { MemoryRole::of(unsafe { CStr::from_ptr(row.role) }) };
        match role {
            Some(role) => measured.rows.push(MemoryRow { device: text(row.device), buffer_type: text(row.buffer_type), role, bytes: row.bytes as u64, host: row.host }),
            None => measured.unknown.push(text(row.role)),
        }
    }));
    // A panic cannot unwind into C++; it is counted, and `Measured::through` refuses the partial measurement.
    if let Err(_panic) = recorded {
        let measured = unsafe { &mut *measured };
        measured.lost = measured.lost.saturating_add(1);
    }
}

impl Model {
    /// What a fresh shadow of `geometry` would hold once loaded, writing and allocating nothing
    /// (native code's dry run of the same writer).
    pub fn measure_fresh_shadow(&self, geometry: &FreshGeometry<'_>) -> Result<Vec<MemoryRow>, LearnRefusal> {
        let step = "measure_fresh_shadow";
        let fresh = FreshText::of(geometry, step)?;
        let empty = c_path(Path::new(""), step)?;
        Measured::through(step, |sink, thrown| unsafe { continuum_lora_write_fresh(self.as_ptr(), &fresh.native(&empty), sink, thrown) }, || LearnRefusal { step, message: "native code refused the fresh adapter (no target matched this model)".into() })
    }

    /// Write a fresh shadow at `path`: it leaves the model's output unchanged until its first
    /// optimizer step.
    pub fn write_fresh_shadow(&self, path: &Path, geometry: &FreshGeometry<'_>) -> Result<(), LearnRefusal> {
        let step = "write_fresh_shadow";
        let fresh = FreshText::of(geometry, step)?;
        let path = c_path(path, step)?;
        let native = Native::call(step, |thrown| unsafe { continuum_lora_write_fresh(self.as_ptr(), &fresh.native(&path), std::ptr::null(), thrown) });
        if let Some(failed) = native.failed(step) {
            return Err(failed);
        }
    }

    /// Load the shadow at `path` where her optimizer's block can be mapped (MIND-PARTS §8c point 3): beside the weights
    /// on a device that wraps host memory (Metal, the CPU), in host memory on one that cannot (CUDA, Vulkan), so her
    /// optimizer state is her gene's block on every device and learning holds no device byte there.
    pub fn load_shadow(&self, path: &Path) -> Result<LoraAdapter, LearnRefusal> {
        let step = "load_shadow";
        let native = c_path(path, step)?;
        let raw = unsafe { sys::llama_adapter_lora_init_placed(self.as_ptr(), native.as_ptr(), sys::llama_adapter_placement_LLAMA_ADAPTER_PLACEMENT_SHADOW) };
        std::ptr::NonNull::new(raw)
            .map(|ptr| LoraAdapter { ptr })
            .ok_or_else(|| LearnRefusal { step, message: format!("native code could not load the shadow at {}", path.display()) })
    }

    /// What loading the adapter at `path` would hold, allocating nothing.
    pub fn measure_adapter(&self, path: &Path) -> Result<Vec<MemoryRow>, LearnRefusal> {
        let step = "measure_adapter";
        let path = c_path(path, step)?;
        Measured::through(step, |sink, thrown| unsafe { continuum_adapter_measure(self.as_ptr(), path.as_ptr(), sink, thrown) }, || LearnRefusal { step, message: "native code could not measure the adapter (it does not fit this model, or could not be read)".into() })
    }
}

impl LoraAdapter {
    /// Write this adapter's weights to `path` (GGUF), read from wherever its tensors live. Weights that are not all finite
    /// are refused and leave no file: kept, they would replace the last good ones for good (the M5, 2026-12-17: a replay
    /// of 256 one-row commits ended with every tensor NaN).
    pub fn save(&self, path: &Path) -> Result<(), LearnRefusal> {
        let step = "save_adapter";
        let native = c_path(path, step)?;
        if unsafe { sys::llama_adapter_lora_save(self.ptr.as_ptr(), native.as_ptr()) } != 0 {
            return Err(LearnRefusal { step, message: format!("native code could not save the adapter's weights to {}", path.display()) });
        }
        if !finite(&native, step)? {
            let left = match std::fs::remove_file(path) {
                Ok(()) => String::new(),
                Err(error) => format!("; the file stays at {}: {error}", path.display()),
            };
            return Err(LearnRefusal { step, message: format!("the adapter's weights, read back, are not all finite numbers{left}") });
        }
        Ok(())
    }
}

/// Whether the adapter file at `path` holds only finite weights; a throw while reading it is a refusal of `step`, never
/// read as "not finite".
fn finite(path: &CStr, step: &'static str) -> Result<bool, LearnRefusal> {
    let native = Native::call(step, |thrown| unsafe { continuum_adapter_file_finite(path.as_ptr(), thrown) });
    match native.failed(step) {
        Some(failed) => Err(failed),
        None => Ok(native == Native::Done),
    }
}

/// A fresh geometry's text, kept alive while native code reads it.
struct FreshText {
    targets: CString,
    rank: i32,
    alpha: f32,
    seed: u32,
    top_layers: i32,
}

impl FreshText {
    fn of(geometry: &FreshGeometry<'_>, step: &'static str) -> Result<Self, LearnRefusal> {
        let targets = CString::new(geometry.targets.join(",")).map_err(|_| LearnRefusal { step, message: "a target with a NUL".into() })?;
        let (Ok(rank), Ok(top_layers)) = (i32::try_from(geometry.rank), i32::try_from(geometry.top_layers)) else {
            return Err(LearnRefusal { step, message: "a rank or layer count past what native code takes".into() });
        };
        Ok(Self { targets, rank, alpha: geometry.alpha, seed: geometry.seed, top_layers })
    }

    fn native(&self, path: &CStr) -> Fresh {
        Fresh { rank: self.rank, alpha: self.alpha, targets: self.targets.as_ptr(), seed: self.seed, top_layers: self.top_layers, path: path.as_ptr() }
    }
}

impl Learner<'_, '_> {
    /// What `shadow` learning a reply of `reply` rows ending a lesson of `lesson` rows (her context and the reply, what
    /// its attention reads) in tiles of `tile` rows would hold on this context, allocating nothing on the device: its
    /// optimizer's own state, the walk's host memory, and per shared compute buffer what its largest tile needs in all,
    /// what the buffer holds, and the growth between them, the part leased. Priced as the walk runs it, one tile
    /// inside one scheduler with nothing kept between units: the whole-reply graph beside a second serving arena it
    /// replaced asked 5,772,129,664 bytes for Kimi's 169-row lesson on the 5090 (2026-12-07) and credited none of the
    /// 3,275,841,792 the context held.
    pub fn cost(&mut self, shadow: &Shadow, tile: NonZeroU32, reply: NonZeroU32, lesson: NonZeroU32) -> Result<ShadowMeasure, LearnRefusal> {
        let params = shadow_params(shadow, std::ptr::from_mut(self.holder()).cast());
        let ctx = self.ctx.as_ptr();
        let rows = Measured::through("learn_cost", |sink, thrown| unsafe { continuum_opt_learn_cost(ctx, params, tile.get(), reply.get(), lesson.get(), sink, thrown) }, || self.refusal("learn_cost"))?;
        let growths = MemoryRow::growths(&rows);
        let (optimizer, mut workspace): (Vec<_>, Vec<_>) = rows.into_iter().partition(|row| matches!(row.role, MemoryRole::OptimizerStatic | MemoryRole::OptimizerHost));
        workspace.extend(growths);
        Ok(ShadowMeasure { optimizer, workspace })
    }

    /// What one in-place step of `shadow` would hold on this context, allocating nothing: her newest `rows` rows labelled
    /// in an ordinary decode at the end of a context of `context` rows, committed in the step, nothing retained. The
    /// walk's tile (`cost`) is not this graph: it casts every cached position to F32 and concatenates it per layer.
    pub fn in_place_cost(&mut self, shadow: &Shadow, rows: NonZeroU32, context: NonZeroU32) -> Result<ShadowMeasure, LearnRefusal> {
        let params = shadow_params(shadow, std::ptr::from_mut(self.holder()).cast());
        let ctx = self.ctx.as_ptr();
        let measured = Measured::through("in_place_cost", |sink, thrown| unsafe { continuum_opt_in_place_cost(ctx, params, rows.get(), context.get(), sink, thrown) }, || self.refusal("in_place_cost"))?;
        let growths = MemoryRow::growths(&measured);
        let (optimizer, mut workspace): (Vec<_>, Vec<_>) = measured.into_iter().partition(|row| matches!(row.role, MemoryRole::OptimizerStatic | MemoryRole::OptimizerHost));
        workspace.extend(growths);
        Ok(ShadowMeasure { optimizer, workspace })
    }

    /// Save `adapter` as a generation in `into`: `adapter.gguf` (its weights) and `optimizer.gguf`
    /// (its optimizer state, bound to `binding`). Returns the optimizer steps it had committed.
    pub fn save_generation(&mut self, adapter: &LoraAdapter, into: &Path, binding: &str) -> Result<u64, LearnRefusal> {
        let step = "save_generation";
        std::fs::create_dir_all(into).map_err(|e| LearnRefusal { step, message: format!("{}: {e}", into.display()) })?;
        let weights = c_path(&into.join("adapter.gguf"), step)?;
        if unsafe { sys::llama_adapter_lora_save(adapter.ptr.as_ptr(), weights.as_ptr()) } != 0 {
            return Err(LearnRefusal { step, message: "native code could not save the adapter's weights".into() });
        }
        let optimizer = c_path(&into.join("optimizer.gguf"), step)?;
        let binding = CString::new(binding).map_err(|_| LearnRefusal { step, message: "a binding with a NUL".into() })?;
        let native = Native::call("shadow_state_write", |thrown| unsafe { continuum_opt_shadow_state_write_path(self.ctx.as_ptr(), adapter.ptr.as_ptr(), &ShadowFile { path: optimizer.as_ptr(), binding: binding.as_ptr() }, thrown) });
        if let Some(failed) = native.failed("shadow_state_write") {
            return Err(failed);
        }
        if native == Native::Refused {
            return Err(self.refusal("shadow_state_write"));
        }
        let steps = unsafe { sys::llama_opt_shadow_steps(self.ctx.as_ptr(), adapter.ptr.as_ptr()) };
        u64::try_from(steps).map_err(|_| LearnRefusal { step, message: format!("native code counted {steps} steps") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" {
        // learn_boundary_probe.cpp: measures one row, then does what `act` says, through the boundary's one guard.
        fn continuum_boundary_probe(act: c_int, said: *const c_char, sink: *const Sink, thrown: *mut Thrown) -> c_int;
    }
    const DONE: c_int = 0;
    const REFUSE: c_int = 1;
    const THROW: c_int = 2;
    const THROW_FOREIGN: c_int = 3;
    const NO_MEMORY: c_int = 4;
    const OUT_OF_RANGE: c_int = 5;
    const OWN_TYPE: c_int = 6;

    /// One probe call through [`Measured::through`], the path every measurement takes.
    fn probe(act: c_int, said: &str) -> Result<Vec<MemoryRow>, LearnRefusal> {
        let said = CString::new(said).expect("test: no NUL in the probe text"); // expect: the test's own precondition
        Measured::through("probe", |sink, thrown| unsafe { continuum_boundary_probe(act, said.as_ptr(), sink, thrown) }, || LearnRefusal { step: "probe", message: "refused".into() })
    }

    /// The refusal a throw of `act` saying `said` is.
    fn threw(act: c_int, said: &str) -> String {
        probe(act, said).expect_err("test: a throw is a refusal").message // expect: the test's own precondition
    }

    fn named(kind: &str, said: &str) -> String {
        format!(
            "native code threw a {kind} exception (#{:08x}, its text handed to this node's log as a warning under that fingerprint): the step is refused and the core keeps running",
            fnv1a(said.as_bytes())
        )
    }

    // what this catches: a throw's cause dropped at the boundary, so every failure reads "native code threw" (the M5,
    // 2026-12-22 02:25Z and 02:37Z, learn_cost), and a row measured before the throw kept as if the measure ran.
    #[test]
    fn a_throw_is_refused_by_its_family_and_fingerprint_and_its_rows_are_dropped() {
        assert_eq!(threw(THROW, "first failure"), named("Runtime", "first failure"));
        assert_eq!(probe(DONE, "").map(|rows| rows.len()).map_err(|refused| refused.message), Ok(1), "the next call on the same thread runs and keeps its row");
        assert_eq!(probe(REFUSE, "").map_err(|refused| refused.message), Err("refused".to_owned()), "a refusal is not a throw and carries nothing of the last one");
        assert_eq!(threw(OUT_OF_RANGE, "index 9"), named("OutOfRange", "index 9"), "the most derived family, the same on every compiler");
        assert_eq!(threw(OWN_TYPE, "own"), named("Runtime", "own"), "a type of native code's own reads as the standard family it derives from");
        assert!(threw(THROW_FOREIGN, "").contains("not a std::exception"));
        assert!(threw(NO_MEMORY, "").contains("could not allocate"));
        assert_ne!(named("Runtime", "a"), named("Runtime", "b"), "two texts are told apart");
    }

    // what this catches: a private path leaving the node in a refusal, on any OS, whole or cut (Codex on #6511).
    #[test]
    fn no_part_of_a_thrown_text_leaves_the_node() {
        let texts = [
            "cannot open /Users/someone/.continuum/minds/a/adapter.gguf".to_owned(),
            r"cannot open C:\Users\someone\AppData\continuum\adapter.gguf".to_owned(),
            r"cannot open \\server\share\someone\adapter.gguf".to_owned(),
            "cannot open \"/Users/some one/My Minds/adapter.gguf\"".to_owned(),
            format!("cannot open /Users/someone/{}/secret-folder", "deep/".repeat(60)),
        ];
        for text in &texts {
            let message = threw(THROW, text);
            for private in ["someone", "Users", "server", "some one", "My Minds", "secret", "adapter.gguf", "AppData"] {
                assert!(!message.contains(private), "{private:?} left the node in {message:?}");
            }
        }
    }

    /// A node log that keeps what it is handed, for a subscriber the test installs.
    #[derive(Clone, Default)]
    struct Kept(std::sync::Arc<parking_lot::Mutex<Vec<u8>>>);
    impl std::io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Kept {
        type Writer = Kept;
        fn make_writer(&'a self) -> Kept {
            self.clone()
        }
    }

    /// A Thrown as native code leaves it after a runtime_error saying `said`.
    fn thrown(said: &[u8]) -> Thrown {
        let mut thrown = Thrown::new();
        for (at, byte) in said.iter().enumerate() {
            thrown.text[at] = c_char::from_ne_bytes([*byte]);
        }
        thrown.len = said.len();
        thrown.kind = 10;
        thrown
    }

    // what this catches: a text with a line break splitting the node's log line (Codex on 6f896c574a), the text reaching
    // the probe ledger (no probe class on its event), and the thrown text (which can name any path) reaching the refusal.
    #[test]
    fn the_log_line_is_one_line_and_the_refusal_holds_no_text() {
        let log = Kept::default();
        let node = tracing_subscriber::fmt().with_writer(Kept(std::sync::Arc::clone(&log.0))).with_ansi(false).finish();
        let throw = tracing::subscriber::with_default(node, || thrown(b"/private/two\nlines\x1b[0m").exported("probe"));
        let kept = log.0.lock();
        let line = std::str::from_utf8(&kept).expect("test: the line is text"); // expect: the test's own precondition
        assert_eq!(line.matches('\n').count(), 1, "one line, ended once: {line:?}");
        assert!(line.contains(r"/private/two\nlines\u{1b}[0m"), "escaped: {line:?}");
        assert!(!line.contains("probe_class"), "a log line, not a probe: {line:?}");
        let message = Native::Threw(throw).failed("probe").expect("test: a throw is a refusal").message; // expect: the test's own precondition
        assert!(message.contains(&format!("#{:08x}", throw.fingerprint)), "{message}");
        assert!(!message.contains("/private") && !message.contains("lines"), "no thrown text in the refusal: {message}");
    }

    // what this catches: one thread reading another's throw, which a shared last-error slot would hand it.
    #[test]
    fn concurrent_throws_each_read_their_own() {
        let threads: Vec<_> = (0..8)
            .map(|at| {
                std::thread::spawn(move || {
                    for turn in 0..200 {
                        let said = format!("thread {at} turn {turn}");
                        assert_eq!(threw(THROW, &said), named("Runtime", &said));
                        assert_eq!(probe(DONE, "").map(|rows| rows.len()).map_err(|refused| refused.message), Ok(1));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().expect("test: a probe thread panicked"); // expect: the test's own precondition
        }
    }

    /// A GGUF of one F32 tensor holding `weights`, as an adapter file is laid out.
    fn gguf(weights: [f32; 2]) -> Vec<u8> {
        let mut file = b"GGUF".to_vec();
        file.extend(3u32.to_le_bytes());
        file.extend(1u64.to_le_bytes()); // tensors
        file.extend(0u64.to_le_bytes()); // keys
        file.extend(1u64.to_le_bytes());
        file.extend(b"a");
        file.extend(1u32.to_le_bytes()); // dimensions
        file.extend(2u64.to_le_bytes());
        file.extend(0u32.to_le_bytes()); // F32
        file.extend(0u64.to_le_bytes()); // offset
        file.resize(file.len().next_multiple_of(32), 0);
        file.extend(weights.iter().flat_map(|weight| weight.to_le_bytes()));
        file.resize(file.len().next_multiple_of(32), 0);
        file
    }

    // what this catches: weights that are not numbers read as good ones. Regression for the M5, 2026-12-17 06:29Z: a
    // replay's adapter ended all NaN and was saved, as a mind's would have been, over her last good pair.
    #[test]
    fn only_a_file_of_finite_weights_is_finite() {
        let path = std::env::temp_dir().join(format!("finite-{}.gguf", std::process::id()));
        let native = c_path(&path, "test").expect("test: a path"); // expect: the test's own precondition
        let read = |bytes: &[u8]| {
            std::fs::write(&path, bytes).expect("test: written"); // expect: the test's own precondition
            finite(&native, "test").expect("test: the read did not throw") // expect: the test's own precondition
        };
        let whole = gguf([1.0, -2.5]);
        let found = [read(&whole), read(&gguf([1.0, f32::NAN])), read(&gguf([f32::INFINITY, 0.0]))].map(|answer| answer.expect("test: a readable file answers"));
        let cut = read(&whole[..20]);
        std::fs::remove_file(&path).expect("test: removed"); // expect: the test's own precondition
        assert_eq!(found, [true, false, false, false], "finite, NaN, infinite, cut short");
        assert!(!finite(&native, "test").expect("test: the read did not throw"), "a file that is not there"); // expect: the test's own precondition
    }
}
