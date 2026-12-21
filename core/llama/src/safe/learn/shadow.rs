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

/// A fresh shadow's geometry as the boundary takes it.
#[repr(C)]
struct Fresh {
    rank: i32,
    alpha: f32,
    targets: *const c_char,
    seed: u32,
    top_layers: i32,
}

extern "C" {
    fn continuum_lora_write_fresh(model: *const sys::llama_model, path: *const c_char, fresh: *const Fresh, channels: *const Channels) -> c_int;
    fn continuum_adapter_file_finite(path: *const c_char, channels: *const Channels) -> c_int;
    fn continuum_adapter_measure(model: *mut sys::llama_model, path: *const c_char, channels: *const Channels) -> c_int;
    fn continuum_opt_learn_cost(ctx: *mut sys::llama_context, params: sys::llama_opt_params, tile: u32, reply: u32, lesson: u32, channels: *const Channels) -> c_int;
    fn continuum_opt_in_place_cost(ctx: *mut sys::llama_context, params: sys::llama_opt_params, rows: u32, context: u32, channels: *const Channels) -> c_int;
    fn continuum_opt_shadow_state_write_path(ctx: *mut sys::llama_context, shadow: *const sys::llama_adapter_lora, into: *const StateFile, channels: *const Channels) -> c_int;
}

/// What a boundary call answered. A failure is not an answer: [`call`] returns it as the `Err` it is, with the reason
/// native code gave for THIS call, so no caller can read an outcome without handling its failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Done,
    /// Native code refused: the caller names why (its own failure string, read now, is this call's).
    Refused,
}

/// Make one boundary call (learn_boundary.cpp `continuum_outcome`): handed its [`Channels`] (`sink`, null for a call
/// that measures nothing, and the [`Said`] native code fills when it fails), it answers done or refused, or fails by
/// `step`'s name with what native code said.
fn call(step: &'static str, sink: *const Sink, native: impl FnOnce(*const Channels) -> c_int) -> Result<Answer, LearnRefusal> {
    let mut said: Option<String> = None;
    let channels = Channels { sink, said: Said { text: said_text, data: std::ptr::from_mut(&mut said).cast() } };
    let failed = |message: String| Err(LearnRefusal { step, message });
    match (native(&channels), said) {
        (0, _) => Ok(Answer::Done),
        (1, _) => Ok(Answer::Refused),
        (2, _) => failed("native code could not allocate what it needed: the step is refused and the core keeps running".to_owned()),
        (3, Some(what)) => failed(format!("native code threw: {what}; the step is refused and the core keeps running")),
        (3, None) => failed("native code threw something that is not a std::exception: the step is refused and the core keeps running".to_owned()),
        (other, _) => failed(format!("native code returned outcome {other}, which this crate does not know")),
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
    fn through(step: &'static str, measure: impl FnOnce(*const Channels) -> c_int, refused: impl FnOnce() -> LearnRefusal) -> Result<Vec<MemoryRow>, LearnRefusal> {
        let mut measured = Measured::default();
        let sink = Sink { row: measured_row, data: std::ptr::from_mut(&mut measured).cast() };
        if call(step, &sink, measure)? == Answer::Refused {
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
        Measured::through(step, |channels| unsafe { continuum_lora_write_fresh(self.as_ptr(), empty.as_ptr(), &fresh.native(), channels) }, || LearnRefusal { step, message: "native code refused the fresh adapter (no target matched this model)".into() })
    }

    /// Write a fresh shadow at `path`: it leaves the model's output unchanged until its first
    /// optimizer step.
    pub fn write_fresh_shadow(&self, path: &Path, geometry: &FreshGeometry<'_>) -> Result<(), LearnRefusal> {
        let step = "write_fresh_shadow";
        let fresh = FreshText::of(geometry, step)?;
        let path = c_path(path, step)?;
        match call(step, std::ptr::null(), |channels| unsafe { continuum_lora_write_fresh(self.as_ptr(), path.as_ptr(), &fresh.native(), channels) })? {
            Answer::Done => Ok(()),
            Answer::Refused => Err(LearnRefusal { step, message: "native code refused the fresh adapter (no target matched this model, or the write failed)".into() }),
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
        Measured::through(step, |channels| unsafe { continuum_adapter_measure(self.as_ptr(), path.as_ptr(), channels) }, || LearnRefusal { step, message: "native code could not measure the adapter (it does not fit this model, or could not be read)".into() })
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

/// Whether the adapter file at `path` holds only finite weights; a file that cannot be read is no answer, it fails.
fn finite(path: &CStr, step: &'static str) -> Result<bool, LearnRefusal> {
    Ok(call(step, std::ptr::null(), |channels| unsafe { continuum_adapter_file_finite(path.as_ptr(), channels) })? == Answer::Done)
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

    fn native(&self) -> Fresh {
        Fresh { rank: self.rank, alpha: self.alpha, targets: self.targets.as_ptr(), seed: self.seed, top_layers: self.top_layers }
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
        let rows = Measured::through("learn_cost", |channels| unsafe { continuum_opt_learn_cost(ctx, params, tile.get(), reply.get(), lesson.get(), channels) }, || self.refusal("learn_cost"))?;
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
        let measured = Measured::through("in_place_cost", |channels| unsafe { continuum_opt_in_place_cost(ctx, params, rows.get(), context.get(), channels) }, || self.refusal("in_place_cost"))?;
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
        let ctx = self.ctx.as_ptr();
        let into = StateFile { path: optimizer.as_ptr(), binding: binding.as_ptr() };
        if call("shadow_state_write", std::ptr::null(), |channels| unsafe { continuum_opt_shadow_state_write_path(ctx, adapter.ptr.as_ptr(), &into, channels) })? == Answer::Refused {
            return Err(self.refusal("shadow_state_write"));
        }
        let steps = unsafe { sys::llama_opt_shadow_steps(self.ctx.as_ptr(), adapter.ptr.as_ptr()) };
        u64::try_from(steps).map_err(|_| LearnRefusal { step, message: format!("native code counted {steps} steps") })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            finite(&native, "test")
        };
        let whole = gguf([1.0, -2.5]);
        let found = [read(&whole), read(&gguf([1.0, f32::NAN])), read(&gguf([f32::INFINITY, 0.0]))].map(|answer| answer.expect("test: a readable file answers"));
        let cut = read(&whole[..20]);
        std::fs::remove_file(&path).expect("test: removed"); // expect: the test's own precondition
        assert_eq!(found, [true, false, false], "finite, NaN, infinite");
        // what this catches (Joel 2026-12-21, card 31bcb228): a native failure read as an answer, or its reason dropped.
        // A file that cannot be read is no "not finite": it fails, and says what native code threw, through `call`.
        for failed in [cut, finite(&native, "test")] {
            let refusal = failed.expect_err("test: an unreadable file is a failure, not an answer");
            assert!(refusal.message.contains("native code threw: the adapter file could not be read;"), "{}", refusal.message);
        }
    }
}
