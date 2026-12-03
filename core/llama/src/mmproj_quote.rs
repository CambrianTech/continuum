//! What a multimodal projector needs, priced without serving it (fork `mtmd_quote_mmproj`, card
//! ea0cc485): the most tokens one image becomes, whether they must decode in one micro-batch, and
//! the bytes the projector holds. A vision lane sizes its window and micro-batch from these.

use crate::sys;
use std::ffi::CString;
use std::num::NonZeroU32;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MmprojQuote {
    /// The most tokens one image becomes, for a projector with a dynamic-resolution cap; `None`
    /// for one without (fixed tiles): its images are counted one by one ([`MediaCounter`]).
    pub image_max_tokens: Option<NonZeroU32>,
    /// The image's tokens attend to each other both ways, so they decode in ONE micro-batch: the
    /// lane's micro-batch must hold `image_max_tokens`.
    pub non_causal: bool,
    pub host_bytes: u64,
    pub device_bytes: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum MmprojQuoteRefused {
    #[error("invalid projector path: {0}")]
    Path(#[from] std::ffi::NulError),
    #[error("the projector at {} could not be opened", .0.display())]
    Unpriced(std::path::PathBuf),
}

/// Price the projector at `path`, its encoder on the device when `use_gpu`.
pub fn quote_mmproj(path: &Path, use_gpu: bool) -> Result<MmprojQuote, MmprojQuoteRefused> {
    let c_path = CString::new(path.as_os_str().as_encoded_bytes())?;
    // SAFETY: takes no inputs and returns the defaults by value.
    let mut params = unsafe { sys::mtmd_context_params_default() };
    params.use_gpu = use_gpu;
    let mut out = sys::mtmd_mmproj_quote { image_max_tokens: 0, use_non_causal: false, host_bytes: 0, device_bytes: 0 };
    // SAFETY: the path and the result both outlive this synchronous call.
    if !unsafe { sys::mtmd_quote_mmproj(c_path.as_ptr(), params, &mut out) } {
        return Err(MmprojQuoteRefused::Unpriced(path.to_path_buf()));
    }
    // -1 is the fork's "no dynamic cap", never a count
    let image_max_tokens = u32::try_from(out.image_max_tokens).ok().and_then(NonZeroU32::new);
    Ok(MmprojQuote { image_max_tokens, non_causal: out.use_non_causal, host_bytes: out.host_bytes, device_bytes: out.device_bytes })
}

/// One image's size, all a count needs: the projector's own preprocessing and slicing decide its
/// tokens from it, never its pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageSize {
    pub width: NonZeroU32,
    pub height: NonZeroU32,
}

#[derive(Debug, thiserror::Error)]
pub enum MediaCountRefused {
    #[error("the text model could not be opened to count with: {0}")]
    Model(#[from] crate::ModelLoadError),
    #[error("invalid path or text: {0}")]
    Nul(#[from] std::ffi::NulError),
    #[error("the projector at {} could not be bound for counting", .0.display())]
    Projector(std::path::PathBuf),
    #[error("the request names {markers} images in its text but brought {images}")]
    Markers { markers: usize, images: usize },
    #[error("the projector could not preprocess the request's images (mtmd_tokenize {0})")]
    Preprocess(i32),
    #[error(transparent)]
    Template(#[from] crate::ChatRefusal),
}

/// A request's tokens, counted by the fork's own tokenizer before any server sees it: a projector
/// bound for counting (`mtmd_init_for_counting`: preprocessing and slicing run, no weights) over
/// the text model opened with no weights, fed placeholder bitmaps of each image's size.
pub struct MediaCounter {
    // Declared first: dropped before the model they were bound to.
    ctx: std::ptr::NonNull<sys::mtmd_context>,
    templates: crate::ChatTemplates,
    _planner: crate::ContextPlanner,
}

// SAFETY: the counting context is never encoded and mtmd_tokenize is documented thread-safe on a
// shared context; the model it reads is immutable once opened.
unsafe impl Send for MediaCounter {}
unsafe impl Sync for MediaCounter {}

impl MediaCounter {
    pub fn open(text_gguf: &Path, mmproj: &Path) -> Result<Self, MediaCountRefused> {
        let planner = crate::ContextPlanner::open(text_gguf, 0)?;
        let c_path = CString::new(mmproj.as_os_str().as_encoded_bytes())?;
        // SAFETY: takes no inputs and returns the defaults by value.
        let mut params = unsafe { sys::mtmd_context_params_default() };
        params.use_gpu = false;
        params.warmup = false;
        // SAFETY: the path outlives the call; the model outlives the context (field order above).
        let raw = unsafe { sys::mtmd_init_for_counting(c_path.as_ptr(), planner.model().as_ptr(), params) };
        let ctx = std::ptr::NonNull::new(raw).ok_or_else(|| MediaCountRefused::Projector(mmproj.to_path_buf()))?;
        let templates = crate::ChatTemplates::new(planner.model(), None)?;
        Ok(Self { ctx, templates, _planner: planner })
    }

    /// The tokens an OpenAI chat request becomes on the server: rendered through the model's own
    /// template (`--jinja`, as llama-server renders it), then counted with `images` at its media
    /// markers. `request` is the chat request with each image part already a media marker in its
    /// text, as llama-server rewrites it before rendering.
    pub fn count_chat(&self, request: &str, images: &[ImageSize]) -> Result<u64, MediaCountRefused> {
        let prompt = self.templates.render(request, crate::ReasoningFormat::Auto)?.prompt()?;
        self.count(&prompt, images)
    }

    /// The tokens `text` becomes with `images` spliced in at its media markers (one per image,
    /// `MtmdContext::default_marker`).
    pub fn count(&self, text: &str, images: &[ImageSize]) -> Result<u64, MediaCountRefused> {
        let markers = text.matches(crate::MtmdContext::default_marker()).count();
        if markers != images.len() {
            return Err(MediaCountRefused::Markers { markers, images: images.len() });
        }
        let c_text = CString::new(text)?;
        let input = sys::mtmd_input_text { text: c_text.as_ptr(), text_len: c_text.as_bytes().len(), add_special: true, parse_special: true };
        // SAFETY: a null data pointer makes each bitmap a placeholder (mtmd.h): a size, no pixels.
        let bitmaps: Vec<Bitmap> = images
            .iter()
            .map(|size| Bitmap(unsafe { sys::mtmd_bitmap_init(size.width.get(), size.height.get(), std::ptr::null()) }))
            .collect();
        let pointers: Vec<*const sys::mtmd_bitmap> = bitmaps.iter().map(|b| b.0.cast_const()).collect();
        // SAFETY: takes no inputs; freed by the guard.
        let chunks = Chunks(unsafe { sys::mtmd_input_chunks_init() });
        // SAFETY: every pointer stays alive through this synchronous call.
        let rc = unsafe { sys::mtmd_tokenize(self.ctx.as_ptr(), chunks.0, &input, pointers.as_ptr(), pointers.len()) };
        if rc != 0 {
            return Err(MediaCountRefused::Preprocess(rc));
        }
        // SAFETY: the chunks were filled above and live until the guard drops.
        Ok(unsafe { sys::mtmd_helper_get_n_tokens(chunks.0) } as u64)
    }
}

impl Drop for MediaCounter {
    fn drop(&mut self) {
        // SAFETY: created by mtmd_init_for_counting and freed once, before the model.
        unsafe { sys::mtmd_free(self.ctx.as_ptr()) }
    }
}

struct Bitmap(*mut sys::mtmd_bitmap);
impl Drop for Bitmap {
    fn drop(&mut self) {
        // SAFETY: from mtmd_bitmap_init, freed once (a null pointer is ignored by mtmd).
        unsafe { sys::mtmd_bitmap_free(self.0) }
    }
}

struct Chunks(*mut sys::mtmd_input_chunks);
impl Drop for Chunks {
    fn drop(&mut self) {
        // SAFETY: from mtmd_input_chunks_init, freed once.
        unsafe { sys::mtmd_input_chunks_free(self.0) }
    }
}

#[cfg(all(test, feature = "embedding-model-tests"))]
mod tests {
    use super::*;

    // what this catches (card ea0cc485): a vision lane sized from a projector quote that reports no
    // image tokens or no bytes, or that does not open a real projector at all. Its window and its
    // micro-batch are derived from these, so a zero here would size the sidecar to nothing.
    #[test]
    fn a_real_projector_prices_its_image_tokens_and_bytes() -> Result<(), Box<dyn std::error::Error>> {
        let path = std::path::PathBuf::from(std::env::var("CONTINUUM_TEST_MMPROJ")?);
        let quote = quote_mmproj(&path, false)?;
        assert!(quote.host_bytes + quote.device_bytes > 0, "{quote:?}");
        eprintln!("{}: {quote:?}", path.display());
        let missing = quote_mmproj(Path::new("/nonexistent/mmproj.gguf"), false);
        assert!(matches!(missing, Err(MmprojQuoteRefused::Unpriced(_))), "{missing:?}");
        Ok(())
    }

    // what this catches (card ea0cc485): the sidecar sized from a count that differs from what the
    // server's own tokenizer makes of the same request (the placeholder path must be the real one),
    // or a larger image counting fewer tokens.
    #[test]
    fn a_placeholder_count_is_the_real_tokenizers_count() -> Result<(), Box<dyn std::error::Error>> {
        let text_gguf = std::path::PathBuf::from(std::env::var("CONTINUUM_TEST_MMPROJ_TEXT")?);
        let mmproj = std::path::PathBuf::from(std::env::var("CONTINUUM_TEST_MMPROJ")?);
        let counter = MediaCounter::open(&text_gguf, &mmproj)?;
        let marker = crate::MtmdContext::default_marker();
        let text = format!("describe this: {marker}");
        let size = |w: u32, h: u32| ImageSize { width: NonZeroU32::new(w).expect("nonzero"), height: NonZeroU32::new(h).expect("nonzero") };
        let small = counter.count(&text, &[size(512, 512)])?;
        let large = counter.count(&text, &[size(2048, 1536)])?;
        assert!(small > 0 && large >= small, "512x512: {small}, 2048x1536: {large}");

        // the same request through a real projector with real pixels
        let model = crate::Model::load(&text_gguf, crate::ModelParams { n_gpu_layers: 0, use_mmap: true })?;
        let c_mmproj = CString::new(mmproj.as_os_str().as_encoded_bytes())?;
        // SAFETY: the path and model outlive the call; freed below by mtmd_free.
        let real = unsafe { sys::mtmd_init_from_file(c_mmproj.as_ptr(), model.as_ptr(), sys::mtmd_context_params_default()) };
        assert!(!real.is_null(), "the real projector binds");
        let pixels = vec![0u8; 2048 * 1536 * 3];
        // SAFETY: the pixels outlive the bitmap's construction, which copies them.
        let bitmap = Bitmap(unsafe { sys::mtmd_bitmap_init(2048, 1536, pixels.as_ptr()) });
        let c_text = CString::new(text.as_str())?;
        let input = sys::mtmd_input_text { text: c_text.as_ptr(), text_len: c_text.as_bytes().len(), add_special: true, parse_special: true };
        let chunks = Chunks(unsafe { sys::mtmd_input_chunks_init() });
        let pointers = [bitmap.0.cast_const()];
        // SAFETY: every pointer lives through the call.
        assert_eq!(unsafe { sys::mtmd_tokenize(real, chunks.0, &input, pointers.as_ptr(), 1) }, 0);
        let real_count = unsafe { sys::mtmd_helper_get_n_tokens(chunks.0) } as u64;
        drop(chunks);
        // SAFETY: from mtmd_init_from_file, freed once.
        unsafe { sys::mtmd_free(real) };
        eprintln!("512x512 {small}, 2048x1536 placeholder {large}, real {real_count}");
        assert_eq!(large, real_count, "the placeholder count is the real tokenizer's");

        // a chat request, rendered by the model's own template: more than the bare text, by its roles
        let request = format!(r#"{{"messages":[{{"role":"user","content":"Describe this image. {marker}"}}]}}"#);
        let chat = counter.count_chat(&request, &[size(2048, 1536)])?;
        eprintln!("chat request at 2048x1536: {chat}");
        assert!(chat > large, "the template adds its role tokens: chat {chat}, bare {large}");
        Ok(())
    }
}
