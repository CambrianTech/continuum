//! A single preparation path for both real media and dimension-only quotes.
use super::{sys, MtmdContext};
use std::{ffi::CString, num::NonZeroU32, ptr::NonNull};

/// Cost of one image marker including the projector's wrapper tokens.
/// Image embeddings are a subset of total rows. Position advance can differ
/// from both on models using multidimensional rotary positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameCost {
    pub image_rows: NonZeroU32,
    pub total_rows: NonZeroU32,
    pub positions: NonZeroU32,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaError {
    #[error("projector cannot process images")]
    NoVision,
    #[error("projector cannot fit this leased surface")]
    UnsupportedFrame,
    #[error("device refused frame preparation: {0}")]
    FramePreparation(String),
    #[error("this projector needs a non-causal image batch")]
    NonCausal,
    #[error("device projection refused with status {0}")]
    Project(i32),
    #[error("previous device row reader has not completed")]
    ReaderBusy,
    #[error("image dimensions exceed native RGB buffer range")]
    SizeRefused,
    #[error("input did not decode as a still image")]
    InvalidImage,
    #[error("media allocation failed")]
    Allocation,
    #[error("invalid prompt byte at {0}")]
    InvalidText(usize),
    #[error("mtmd_tokenize returned {0}, check marker and projector")]
    Tokenize(i32),
    #[error("missing media chunk")]
    MissingChunk,
    #[error("invalid or inconsistent media row count")]
    InvalidRows,
    #[error("loaded projector or model changed")]
    BindingChanged,
    #[error("camera grant or publication retired before visual completion")]
    DeliveryRetired,
    #[error("visual walk diverged from the planned frame spans")]
    SpanMismatch,
    #[error("invalid sequence or batch size")]
    InvalidBatch,
    #[error("native visual batch refused: {0}")]
    NativeBatch(#[source] crate::DecodeRefusal),
    #[error("invalid position advance")]
    InvalidPositions,
    #[error("mtmd_helper_eval_chunks returned {0}")]
    Evaluate(i32),
}
pub(super) struct Bitmap(NonNull<sys::mtmd_bitmap>);
impl Drop for Bitmap {
    fn drop(&mut self) {
        unsafe { sys::mtmd_bitmap_free(self.0.as_ptr()) }
    }
}

struct Chunks(NonNull<sys::mtmd_input_chunks>);
mod layout;
mod project;
mod slice;
mod walk;
pub use project::{ProjectedVisual, RowLayout};
pub(crate) use project::{retire, Rows};
pub use walk::{VisualProgress, VisualSpan, VisualVisit, VisualWalk};
// SAFETY: mtmd_input_chunks owns its vector, including text tokens and
// unique image buffers. No bitmap, projector or thread-local allocator is
// borrowed after tokenization. Only the owner may access or free the list.
// Keep Sync unimplemented. Frame leases are independently checked by Rust.
unsafe impl Send for Chunks {}

impl Drop for Chunks {
    fn drop(&mut self) {
        unsafe { sys::mtmd_input_chunks_free(self.0.as_ptr()) }
    }
}

impl super::VisualPreparer {
    /// Price the final crop size on this projector without reading pixels or
    /// advancing a sequence. Only the frame marker is counted, without BOS.
    pub fn frame_cost(
        &self,
        width: NonZeroU32,
        height: NonZeroU32,
    ) -> Result<FrameCost, MediaError> {
        self.visual_cost(&[VisualPart::Frame((width, height))], false)
    }

    /// Size the complete ordered input without reading any pixels or advancing KV.
    pub fn visual_cost(
        &self,
        parts: &[VisualPart<'_, (NonZeroU32, NonZeroU32)>],
        add_special: bool,
    ) -> Result<FrameCost, MediaError> {
        self.project_parts(parts, add_special, |&size| Self::shape(size))?
            .cost()
    }

    /// Derive sizes and writers from the same ordered leases. Native chunks
    /// can contain extra text wrappers; only an image consumes a lease.
    pub fn prepare_surfaces<'a>(
        &self,
        parts: impl Into<Vec<VisualPart<'a, FrameInput>>>,
        add_special: bool,
    ) -> Result<PreparedVisual, MediaError> {
        let parts = parts.into();
        let chunks = self.project_parts(&parts, add_special, |frame| {
            Self::shape(frame.descriptor().size)
        })?;
        // Each evaluation owns its writer until the backend fence retires.
        // Only the underlying immutable surface may be shared across walks.
        let mut frames = parts.into_iter().filter_map(|part| match part {
            VisualPart::Text { .. } => None,
            VisualPart::Frame(writer) => Some(writer),
        });
        let mut writers = Vec::new();
        let cost = chunks.measure(|index, chunk| {
            writers.resize_with(index + 1, || None);
            let input = frames.next().ok_or(MediaError::MissingChunk)?;
            let mut profile = std::mem::MaybeUninit::uninit();
            // SAFETY: this chunk belongs to the immutable list above. Neither
            // the profile nor the worker borrows native memory after this call.
            let profile = unsafe {
                if !sys::mtmd_describe_frame(self.0.ctx.ptr.as_ptr(), chunk, profile.as_mut_ptr()) {
                    return Err(MediaError::UnsupportedFrame);
                }
                profile.assume_init()
            };
            writers[index] = Some(input.prepare(self, permit::from_profile(profile)?)?);
            Ok(())
        })?;
        if frames.next().is_some() {
            return Err(MediaError::MissingChunk);
        }
        Ok(PreparedVisual {
            chunks,
            cost,
            projector: self.0.ctx.identity.clone(),
            next: 0,
            writers,
        })
    }

    fn shape((width, height): (NonZeroU32, NonZeroU32)) -> Result<Bitmap, MediaError> {
        let (w, h) = (width.get(), height.get());
        w.checked_mul(h)
            .and_then(|n| n.checked_mul(3))
            .filter(|n| *n <= i32::MAX as u32)
            .ok_or(MediaError::SizeRefused)?;
        // A null data pointer requests a counting-only placeholder.
        NonNull::new(unsafe { sys::mtmd_bitmap_init(w, h, std::ptr::null()) })
            .map(Bitmap)
            .ok_or(MediaError::Allocation)
    }

    /// Decode once on the projector owner. The resulting chunks stay on that worker.
    pub fn prepare_visual(
        &self,
        parts: &[VisualPart<'_, &[u8]>],
        add_special: bool,
    ) -> Result<PreparedVisual, MediaError> {
        let chunks = self.project_parts(parts, add_special, |bytes| {
            let bitmap = self.0.ctx.decode_bitmap(bytes)?;
            if unsafe { sys::mtmd_bitmap_is_audio(bitmap.0.as_ptr()) } {
                return Err(MediaError::InvalidImage);
            }
            Ok(bitmap)
        })?;
        let cost = chunks.cost()?;
        Ok(PreparedVisual {
            chunks,
            cost,
            projector: self.0.ctx.identity.clone(),
            next: 0,
            writers: Vec::new(),
        })
    }

    fn project_parts<T>(
        &self,
        parts: &[VisualPart<'_, T>],
        add_special: bool,
        mut decode: impl FnMut(&T) -> Result<Bitmap, MediaError>,
    ) -> Result<Chunks, MediaError> {
        if !self.0.ctx.supports_vision() {
            return Err(MediaError::NoVision);
        }
        if !parts.iter().any(|p| matches!(p, VisualPart::Frame(_))) {
            return Err(MediaError::MissingChunk);
        }
        // Allocate the backing stores first. Nothing moves while native code borrows them.
        let mut bitmaps = Vec::new();
        let mut texts = Vec::with_capacity(parts.len());
        let mut native = Vec::with_capacity(parts.len());
        for part in parts {
            let mut input = sys::mtmd_input_part {
                text: std::ptr::null(),
                bitmap: std::ptr::null(),
            };
            match part {
                VisualPart::Frame(frame) => {
                    let bitmap = decode(frame)?;
                    input.bitmap = bitmap.0.as_ptr();
                    bitmaps.push(bitmap);
                }
                VisualPart::Text {
                    text,
                    parse_special,
                } => {
                    if let Some(i) = text.as_bytes().iter().position(|&b| b == 0) {
                        return Err(MediaError::InvalidText(i));
                    }
                    texts.push(sys::mtmd_input_text {
                        text: text.as_ptr().cast(),
                        text_len: text.len(),
                        add_special: false,
                        parse_special: *parse_special,
                    });
                    input.text = &texts[texts.len() - 1];
                }
            }
            native.push(input);
        }
        let refs: Vec<_> = native.iter().map(std::ptr::from_ref).collect();
        let chunks = Chunks(
            NonNull::new(unsafe { sys::mtmd_input_chunks_init() }).ok_or(MediaError::Allocation)?,
        );
        let rc = unsafe {
            sys::mtmd_tokenize_from_parts(
                self.0.ctx.ptr.as_ptr(),
                chunks.0.as_ptr(),
                refs.as_ptr(),
                refs.len(),
                add_special,
            )
        };
        if rc != 0 {
            return Err(MediaError::Tokenize(rc));
        }
        Ok(chunks)
    }
}
impl MtmdContext {
    pub(super) fn decode_bitmap(&self, bytes: &[u8]) -> Result<Bitmap, MediaError> {
        let raw = unsafe {
            sys::mtmd_helper_bitmap_init_from_buf(
                self.ptr.as_ptr(),
                bytes.as_ptr(),
                bytes.len(),
                false,
                sys::mtmd_helper_init_opt_default(),
            )
        };
        let bitmap = NonNull::new(raw.bitmap).map(Bitmap);
        if !raw.video_ctx.is_null() {
            unsafe { sys::mtmd_helper_video_free(raw.video_ctx) };
            return Err(MediaError::InvalidImage);
        }
        bitmap.ok_or(MediaError::InvalidImage)
    }

    /// Takes ownership of the bitmap. Both allocations outlive consumption.
    pub(super) fn with_chunks<T>(
        &self,
        bitmap: Bitmap,
        text: &str,
        add_special: bool,
        consume: impl FnOnce(NonNull<sys::mtmd_input_chunks>) -> Result<T, MediaError>,
    ) -> Result<T, MediaError> {
        let chunks = Chunks(
            NonNull::new(unsafe { sys::mtmd_input_chunks_init() }).ok_or(MediaError::Allocation)?,
        );
        let c_text = CString::new(text).map_err(|e| MediaError::InvalidText(e.nul_position()))?;
        let input = sys::mtmd_input_text {
            text: c_text.as_ptr(),
            text_len: c_text.as_bytes().len(),
            add_special,
            parse_special: true,
        };
        let mut image = bitmap.0.as_ptr().cast_const();
        let rc = unsafe {
            sys::mtmd_tokenize(self.ptr.as_ptr(), chunks.0.as_ptr(), &input, &mut image, 1)
        };
        if rc != 0 {
            return Err(MediaError::Tokenize(rc));
        }
        consume(chunks.0)
    }
}

/// Template syntax and literal content stay distinct. A literal marker cannot select a frame.
pub enum VisualPart<'a, T> {
    Text { text: &'a str, parse_special: bool },
    Frame(T),
}

/// Metadata that can outlive a consumed lease. Size is the requested input
/// before the projector applies its model-specific fit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameView {
    pub surface: continuum_frame::SurfaceDesc,
    pub region: continuum_frame::Region,
    pub size: (NonZeroU32, NonZeroU32),
}

/// A held observation. Only the projector knows the final patch-aligned
/// dimensions and normalization. Fit once those are known on the preparation
/// worker, before sending the ready writer to the engine.
pub struct FrameInput {
    view: FrameView,
    fit: Box<dyn FnOnce(&super::VisualPreparer, continuum_pass::fit::Target) -> Result<Box<dyn FrameWriter>, MediaError> + Send>,
}

impl FrameInput {
    pub fn new(
        view: FrameView,
        fit: impl FnOnce(&super::VisualPreparer, continuum_pass::fit::Target) -> Result<Box<dyn FrameWriter>, MediaError> + Send + 'static,
    ) -> Self {
        Self { view, fit: Box::new(fit) }
    }

    pub fn descriptor(&self) -> FrameView { self.view }

    fn prepare(self, owner: &super::VisualPreparer, target: continuum_pass::fit::Target) -> Result<FrameSource, MediaError> {
        let source = FrameSource::new((self.fit)(owner, target)?);
        if source.view != self.view {
            return Err(MediaError::BindingChanged);
        }
        Ok(source)
    }
}

mod permit;
pub use permit::FramePermit;

/// One graph submission. The writer owns its source, scratch and landing
/// until the encoder retires the graph, including on early return.
///
/// # Safety
/// Validate device, layout and full coverage. Queue on the encoder stream
/// or establish device ordering before returning true. Retain every lease
/// touched by accepted device work through landed, including on refusal
/// after dispatch. Neither callback may unwind.
pub unsafe trait FrameWriter: Send {
    fn descriptor(&self) -> FrameView;
    fn queue(&mut self, permit: FramePermit) -> bool;
    fn landed(&mut self, success: bool);
}

/// Keep a stable observation identity when projection retires the GPU lease.
/// Each source lends its writer to exactly one encoding operation.
struct FrameSource {
    view: FrameView,
    writer: Option<Box<dyn FrameWriter>>,
}

impl FrameSource {
    fn new(writer: Box<dyn FrameWriter>) -> Self {
        Self {
            view: writer.descriptor(),
            writer: Some(writer),
        }
    }

    fn take(&mut self) -> Option<Box<dyn FrameWriter>> {
        self.writer.take()
    }
}

/// Owned native input transferable to the lane. A rejected or cancelled prompt releases the remaining chunks.
pub struct PreparedVisual {
    projector: std::sync::Arc<()>,
    chunks: Chunks,
    cost: FrameCost,
    next: usize,
    writers: Vec<Option<FrameSource>>,
}
impl PreparedVisual {
    pub fn cost(&self) -> FrameCost {
        self.cost
    }
    pub fn remaining(&self) -> usize {
        (unsafe { sys::mtmd_input_chunks_size(self.chunks.0.as_ptr()) }) - self.next
    }
}

impl Chunks {
    fn cost(&self) -> Result<FrameCost, MediaError> {
        self.measure(|_, _| Ok(()))
    }

    fn measure(
        &self,
        mut image: impl FnMut(usize, *const sys::mtmd_input_chunk) -> Result<(), MediaError>,
    ) -> Result<FrameCost, MediaError> {
        let ptr = self.0.as_ptr();
        let mut rows = 0usize;
        for i in 0..unsafe { sys::mtmd_input_chunks_size(ptr) } {
            let c = unsafe { sys::mtmd_input_chunks_get(ptr, i) };
            if c.is_null() {
                return Err(MediaError::MissingChunk);
            }
            if unsafe { sys::mtmd_input_chunk_get_type(c) }
                == sys::mtmd_input_chunk_type_MTMD_INPUT_CHUNK_TYPE_IMAGE
            {
                image(i, c)?;
                rows = rows
                    .checked_add(unsafe { sys::mtmd_input_chunk_get_n_tokens(c) })
                    .ok_or(MediaError::InvalidRows)?;
            }
        }
        FrameCost::from_counts(
            rows,
            unsafe { sys::mtmd_helper_get_n_tokens(ptr) },
            unsafe { sys::mtmd_helper_get_n_pos(ptr) },
        )
    }
}
impl FrameCost {
    fn from_counts(rows: usize, total: usize, advance: i32) -> Result<Self, MediaError> {
        let count = |n: usize| {
            u32::try_from(n)
                .ok()
                .and_then(NonZeroU32::new)
                .ok_or(MediaError::InvalidRows)
        };
        let image_rows = count(rows)?;
        let total_rows = count(total)?;
        if total_rows < image_rows {
            return Err(MediaError::InvalidRows);
        }
        let positions = u32::try_from(advance)
            .ok()
            .and_then(NonZeroU32::new)
            .ok_or(MediaError::InvalidPositions)?;
        Ok(FrameCost {
            image_rows,
            total_rows,
            positions,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::FrameCost;

    #[test]
    fn wrapper_rows_and_position_advance_are_distinct() {
        let cost = FrameCost::from_counts(880, 882, 42).expect("valid multi-axis frame");
        assert_eq!(
            (
                cost.image_rows.get(),
                cost.total_rows.get(),
                cost.positions.get()
            ),
            (880, 882, 42)
        );
    }

    #[test]
    fn missing_or_inconsistent_native_counts_are_refused() {
        for (rows, total, positions) in [(0, 2, 2), (2, 1, 1), (1, 1, 0), (1, 1, -1)] {
            assert!(FrameCost::from_counts(rows, total, positions).is_err());
        }
    }
}
