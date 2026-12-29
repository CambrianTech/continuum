//! Multimodal projector — safe wrapper around llama.cpp's `libmtmd`.
//!
//! `libmtmd` is the upstream library that handles vision/audio projection
//! for multimodal models (Qwen2-VL, LLaVA, MiniCPM-V, Llama-3.2-Vision,
//! etc.). It loads a mmproj GGUF (the vision encoder + cross-modal
//! projection weights), encodes raw image / audio bytes into model-
//! native tokens, and evaluates them through a normal llama_context so
//! subsequent text generation can attend over the encoded media.
//!
//! Marked experimental upstream — the C API may change. We pin against
//! the vendored llama.cpp version and re-test on bumps.
//!
//! Typical use (matching mtmd-cli.cpp):
//!
//! ```ignore
//! let model = Model::load("qwen2-vl-7b.gguf", ModelParams::all_layers(llama::Purpose::Serves))?;
//! let mut lctx = model.new_context(ContextParams::default())?;
//! let mtmd = MtmdContext::from_file("mmproj-qwen2-vl.gguf", &model)?;
//! let eval = MtmdEvalParams { n_past: llama::Pos::ZERO, n_batch: 512, seq_id: 0, logits_last: true };
//! let n_past = mtmd.eval_image(&mut lctx, "<__media__>What's in this picture?", &png_bytes, &eval)?;
//! // ... continue with normal sampler.sample(&lctx, ...) loop, starting from n_past
//! ```
//!
//! The `<__media__>` marker (or whatever `mtmd_default_marker()` returns)
//! tells the tokenizer where in the text to splice the image tokens.

/// A single mutable evaluation capability. The encoder reuses its output buffer.
/// Only preparation can fan out across workers.
pub struct VisualProjector(std::sync::Arc<Projection>);

/// Cloneable input capability for SAGE workers. No access to encoder output.
#[derive(Clone)]
pub struct VisualPreparer(std::sync::Arc<Projection>);

struct Projection {
    #[cfg(llama_cuda)]
    ordinal: Option<i32>,
    #[cfg(llama_cuda)]
    fits: std::sync::OnceLock<crate::FrameFits<crate::cuda_frame::Adapter>>,
    #[cfg(llama_metal)]
    fits: std::sync::OnceLock<crate::FrameFits<crate::metal_frame::Adapter>>,
    ctx: MtmdContext,
    // Native context borrows the model. Drop it first even if the last
    // preparation task outlives the evaluation owner.
    _model: std::sync::Arc<Model>,
}

impl VisualProjector {
    pub fn load(path: impl AsRef<Path>, model: std::sync::Arc<Model>) -> Result<Self, String> {
        let ctx = MtmdContext::from_file(path, &model)?;
        if !ctx.supports_vision() {
            return Err(MediaError::NoVision.to_string());
        }
        Ok(Self(std::sync::Arc::new(Projection {
            #[cfg(llama_cuda)]
            ordinal: projector_device(&ctx),
            #[cfg(any(llama_cuda, llama_metal))]
            fits: std::sync::OnceLock::new(),
            ctx, _model: model,
        })))
    }

    pub fn preparer(&self) -> VisualPreparer {
        VisualPreparer(self.0.clone())
    }
}
mod audio;
mod chunks;
pub use audio::*;
pub(crate) use chunks::{retire, Rows};
pub use chunks::{FrameCost, FrameInput, FramePermit, FrameWriter, MediaError, PreparedVisual, ProjectedVisual, RowLayout, VisualPart, VisualProgress, VisualSpan, VisualVisit, VisualWalk};
use continuum_frame::FrameView;
use crate::sys;
use crate::{Context, Model};
use std::ffi::CString;
use std::path::Path;
use std::ptr::NonNull;

/// Which modality the caller is asking the mtmd projector to process.
/// Used for capability checks + error-message specificity. The underlying
/// bitmap helper auto-detects image vs audio from magic bytes either way,
/// but the caller's intent is what tells us which capability to enforce
/// and which projector mismatch to report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Image,
    Audio,
}

/// One media input: the prompt text carrying the marker, the media bytes, and what the caller says
/// they are. They travel together into one evaluation.
#[derive(Debug, Clone, Copy)]
struct Media<'a> {
    text: &'a str,
    bytes: &'a [u8],
    kind: MediaKind,
}

/// Where and how to evaluate a media prompt in an existing llama context.
/// Shared by image and audio evaluation; media bytes remain borrowed separately.
#[derive(Debug, Clone, Copy)]
pub struct MtmdEvalParams {
    /// Starting position in the context; evaluation returns the advanced position.
    pub n_past: crate::Pos,
    /// Maximum number of tokens per evaluation batch.
    pub n_batch: i32,
    /// Sequence in the shared context that receives the tokens.
    pub seq_id: sys::llama_seq_id,
    /// Compute final-token logits when sampling follows this evaluation.
    pub logits_last: bool,
}

/// Multimodal projector context. Loaded once per (mmproj, model) pair and
/// reused across many image evaluations.
pub struct MtmdContext {
    ptr: NonNull<sys::mtmd_context>,
    model: NonNull<sys::llama_model>,
    identity: std::sync::Arc<()>,
}

unsafe impl Send for MtmdContext {}
unsafe impl Sync for MtmdContext {}

impl MtmdContext {
    /// Load a multimodal projector from a mmproj GGUF and bind it to the
    /// given text model. The model must already be loaded — the projector
    /// produces tokens compatible with this specific model's embedding
    /// space, so a Qwen2-VL mmproj only works with a Qwen2-VL text model.
    pub fn from_file(mmproj_path: impl AsRef<Path>, model: &Model) -> Result<Self, String> {
        let path = mmproj_path.as_ref();
        let c_path = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|e| format!("invalid mmproj path: {e}"))?;
        let params = unsafe { sys::mtmd_context_params_default() };
        let raw = unsafe { sys::mtmd_init_from_file(c_path.as_ptr(), model.as_ptr(), params) };
        let ptr = NonNull::new(raw).ok_or_else(|| {
            format!(
                "mtmd_init_from_file failed for {} — wrong mmproj/model pair, missing file, or unsupported architecture",
                path.display()
            )
        })?;
        Ok(Self { ptr, model: NonNull::new(model.as_ptr()).ok_or("missing model")?, identity: std::sync::Arc::new(()) })
    }

    /// `true` if the projector accepts image input. Some mmproj files are
    /// audio-only (e.g., Qwen2-Audio); the policy needs this to skip
    /// routing image media to a model that won't use it.
    pub fn supports_vision(&self) -> bool {
        unsafe { sys::mtmd_support_vision(self.ptr.as_ptr()) }
    }

    /// `true` if the projector accepts audio input.
    pub fn supports_audio(&self) -> bool {
        unsafe { sys::mtmd_support_audio(self.ptr.as_ptr()) }
    }

    /// The default media marker string the tokenizer recognizes (e.g.
    /// `<__media__>`). Caller must include this exact substring inside the
    /// text passed to `eval_image` — that's where the image tokens get
    /// spliced into the prompt.
    pub fn default_marker() -> &'static str {
        unsafe {
            let p = sys::mtmd_default_marker();
            std::ffi::CStr::from_ptr(p)
                .to_str()
                .unwrap_or("<__media__>")
        }
    }

    /// Tokenize `text` (which must contain the media marker, see
    /// `default_marker()`) together with `image_bytes`, then evaluate the
    /// resulting interleaved chunks through `lctx` starting at `params.n_past`.
    ///
    /// Returns the new `n_past` after evaluation — the caller continues
    /// the normal sampler-loop from this position. `params.seq_id` selects which
    /// sequence in the shared context receives the tokens.
    ///
    /// `params.logits_last` controls whether logits for the very last token are
    /// computed (true if the next step is sampling, false if more eval
    /// calls follow).
    ///
    /// Thin wrapper for the single-image case. For audio-only callers see
    /// `eval_audio`; for the eventual mixed-media case, `eval_media` is
    /// the underlying workhorse (currently single-bitmap; multi-marker
    /// support is a follow-up once a real caller needs it).
    pub fn eval_image(
        &self,
        lctx: &mut Context,
        text: &str,
        image_bytes: &[u8],
        params: &MtmdEvalParams,
    ) -> Result<crate::Pos, String> {
        self.eval_media(lctx, Media { text, bytes: image_bytes, kind: MediaKind::Image }, params)
    }

    /// Audio analogue of `eval_image`. The underlying mtmd helper
    /// (`mtmd_helper_bitmap_init_from_buf`) auto-detects audio vs image
    /// from magic bytes and routes through the same bitmap+chunks+eval
    /// pipeline. Different entry points exist (a) so the error messages
    /// and capability checks stay specific to the modality the caller
    /// asked for and (b) because adapter routing reads the request's
    /// ContentPart variant explicitly — silently letting an "image"
    /// caller succeed on audio bytes (or vice versa) would mask a
    /// classification bug upstream.
    ///
    /// Supported audio container formats are whatever miniaudio
    /// understands (wav, mp3, flac per upstream mtmd-helper.h).
    pub fn eval_audio(
        &self,
        lctx: &mut Context,
        text: &str,
        audio_bytes: &[u8],
        params: &MtmdEvalParams,
    ) -> Result<crate::Pos, String> {
        self.eval_media(lctx, Media { text, bytes: audio_bytes, kind: MediaKind::Audio }, params)
    }

    /// Internal workhorse — single-bitmap eval (image OR audio, whichever
    /// the bytes turn out to be). The `kind` argument shapes only the
    /// error messages so failures point at the actual modality the
    /// caller asked for; the underlying mtmd code path is identical.
    fn eval_media(&self, lctx: &mut Context, media: Media<'_>, params: &MtmdEvalParams) -> Result<crate::Pos, String> {
        let Media { text, bytes: media_bytes, kind } = media;
        let bitmap = self.decode_bitmap(media_bytes)
            .map_err(|error| format!("invalid {kind:?}: {error}"))?;
        self.with_chunks(bitmap, text, true, |chunks| {
            // Diagnostic: print chunk structure to stderr so we can compare
            // against brew's verbose output (which shows add_text / image
            // insertions in eval order). Silenced via env to avoid test noise.
            if std::env::var_os("MTMD_DEBUG_CHUNKS").is_some() {
                let n_chunks = unsafe { sys::mtmd_input_chunks_size(chunks.as_ptr()) };
                eprintln!("[mtmd-dbg] mtmd_tokenize produced {} chunks", n_chunks);
                for i in 0..n_chunks {
                    let chunk = unsafe { sys::mtmd_input_chunks_get(chunks.as_ptr(), i) };
                    let ctype = unsafe { sys::mtmd_input_chunk_get_type(chunk) };
                    let n_pos = unsafe { sys::mtmd_input_chunk_get_n_pos(chunk) };
                    eprintln!("[mtmd-dbg]   chunk[{}] type={} n_pos={}", i, ctype, n_pos);
                    if ctype == sys::mtmd_input_chunk_type_MTMD_INPUT_CHUNK_TYPE_TEXT {
                        let mut n_tokens: usize = 0;
                        let toks_ptr = unsafe {
                            sys::mtmd_input_chunk_get_tokens_text(chunk, &mut n_tokens)
                        };
                        if !toks_ptr.is_null() && n_tokens > 0 {
                            let toks = unsafe { std::slice::from_raw_parts(toks_ptr, n_tokens) };
                            eprintln!("[mtmd-dbg]     tokens ({} total): {:?}", n_tokens, toks);
                        }
                    }
                }
            }

            // Step 4: evaluate the chunks through llama_context, advancing n_past.
            let mut new_n_past = params.n_past.native();
            let eval_rc = unsafe {
                sys::mtmd_helper_eval_chunks(
                    self.ptr.as_ptr(),
                    lctx.as_ptr(),
                    chunks.as_ptr(),
                    params.n_past.native(),
                    params.seq_id,
                    params.n_batch,
                    params.logits_last,
                    &mut new_n_past,
                )
            };
            if eval_rc != 0 {
                return Err(MediaError::Evaluate(eval_rc));
            }
            crate::Pos::from_native(new_n_past).ok_or(MediaError::InvalidPositions)
        }).map_err(|error| error.to_string())
    }
}

impl Drop for MtmdContext {
    fn drop(&mut self) {
        unsafe { sys::mtmd_free(self.ptr.as_ptr()) }
    }
}

// ─── Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// What this catches: the default media marker string drifting from
    /// the upstream value the tokenizer expects. If this changes silently
    /// in a llama.cpp bump, prompts built around the OLD marker would
    /// fail at `mtmd_tokenize` with no image tokens spliced in.
    ///
    /// Validated 2026-04-21: hardcoded the helper's return to a wrong
    /// string via test fixture; not strictly mutation-validated since
    /// the upstream constant is opaque, but the assertion documents what
    /// shape the value MUST have.
    #[test]
    fn default_marker_is_well_formed() {
        let m = MtmdContext::default_marker();
        assert!(!m.is_empty(), "default marker must be a non-empty string");
        assert!(
            m.starts_with('<') && m.ends_with('>'),
            "default marker should be a tag-like token, got {m:?}"
        );
    }
}


#[cfg(llama_cuda)]
impl VisualPreparer {
    pub fn cuda_fits(
        &self,
        regions: impl Fn(continuum_blocks::TierKind) -> Result<std::sync::Arc<dyn continuum_blocks::Regions>, MediaError>,
    ) -> Result<&crate::FrameFits<crate::cuda_frame::Adapter>, MediaError> {
        use continuum_blocks::TierKind;
        if let Some(fits) = self.0.fits.get() { return Ok(fits); }
        let ordinal = self.0.ordinal.ok_or(MediaError::UnsupportedFrame)?;
        let device = crate::cuda_frame::Adapter::new(ordinal, regions(TierKind::Vram)?)
            .map_err(|e| MediaError::FramePreparation(e.to_string()))?;
        let tables = regions(TierKind::Ram)?;
        Ok(self.0.fits.get_or_init(|| crate::FrameFits::new(device, tables)))
    }
}

/// One held observation and the projector input it is to be fitted into.
pub struct HeldFrame<H> {
    pub view: FrameView,
    pub frame: crate::Framed,
    pub source: H,
    pub target: continuum_pass::fit::Target,
}

impl VisualPreparer {
    /// The writer that fits `held` into this projector's input, on the device this build runs the projector on.
    /// The one place that names the adapter: a caller brings the node's tiers and never asks which backend it has.
    /// `UnsupportedFrame` where the build has no device adapter.
    pub fn frame_writer<H: crate::FrameHold>(
        &self,
        regions: impl Fn(continuum_blocks::TierKind) -> Result<std::sync::Arc<dyn continuum_blocks::Regions>, MediaError>,
        held: HeldFrame<H>,
    ) -> Result<Box<dyn FrameWriter>, MediaError> {
        let HeldFrame { view, frame, source, target } = held;
        #[cfg(llama_cuda)]
        return self.cuda_fits(regions)?.prepare(view, frame, source, target);
        #[cfg(llama_metal)]
        return self.metal_fits(regions)?.prepare(view, frame, source, target);
        #[cfg(not(any(llama_cuda, llama_metal)))]
        {
            let _ = (regions, view, frame, source, target);
            Err(MediaError::UnsupportedFrame)
        }
    }
}

#[cfg(llama_metal)]
impl VisualPreparer {
    /// As `cuda_fits`, where the projector runs on Metal. One memory, so one tier: the plan's tables and each
    /// frame's working rows are regions of the unified tier, viewed by the device where they lie.
    pub fn metal_fits(
        &self,
        regions: impl Fn(continuum_blocks::TierKind) -> Result<std::sync::Arc<dyn continuum_blocks::Regions>, MediaError>,
    ) -> Result<&crate::FrameFits<crate::metal_frame::Adapter>, MediaError> {
        if let Some(fits) = self.0.fits.get() { return Ok(fits); }
        let unified = regions(continuum_blocks::TierKind::Unified)?;
        let device = crate::metal_frame::Adapter::new(std::sync::Arc::clone(&unified))
            .map_err(|e| MediaError::FramePreparation(e.to_string()))?;
        Ok(self.0.fits.get_or_init(|| crate::FrameFits::new(device, unified)))
    }
}

#[cfg(llama_cuda)]
fn projector_device(ctx: &MtmdContext) -> Option<i32> {
    // SAFETY: called at load before sharing the live projector. Retain the
    // CUDA registry ordinal only, never a pointer to the encoder or its queue.
    unsafe {
        let backend = sys::mtmd_frame_backend(ctx.ptr.as_ptr());
        if backend.is_null() || !sys::ggml_backend_is_cuda(backend) { return None; }
        let device = sys::ggml_backend_get_device(backend);
        if device.is_null() { return None; }
        let registry = sys::ggml_backend_dev_backend_reg(device);
        if registry.is_null() { return None; }
        (0..sys::ggml_backend_reg_dev_count(registry))
            .find(|&i| sys::ggml_backend_reg_dev_get(registry, i) == device)
            .and_then(|i| i.try_into().ok())
    }
}
