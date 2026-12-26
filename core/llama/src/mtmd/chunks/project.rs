//! Encoder ownership stays with the projection worker. Only completed device
//! rows and immutable chunk geometry travel back to the inference lane.
use super::{sys, MediaError, PreparedVisual};
use crate::{Context, Model, VisualProjector};
use continuum_blocks::{HeldForm, Hold};
use std::{ptr::NonNull, sync::Arc};

/// A snapshot of the consuming context's device and input width. Model
/// ownership keeps the backend registration alive across worker handoffs.
#[derive(Clone)]
pub struct RowLayout {
    shape: sys::llama_device_rows_shape,
    projector: Arc<()>,
    model: Arc<Model>,
}

// SAFETY: the device handle is a registry entry, not the mutable context.
// Only shape queries and backend allocation use it on the projection worker.
unsafe impl Send for RowLayout {}
unsafe impl Sync for RowLayout {}

impl VisualProjector {
    /// Called on the lane once, before handing the projector to its worker.
    pub fn row_layout(&self, ctx: &mut Context<'_>) -> Result<RowLayout, MediaError> {
        let eye = &self.0.ctx;
        if unsafe { sys::llama_get_model(ctx.as_ptr()) } != eye.model.as_ptr().cast_const() {
            return Err(MediaError::BindingChanged);
        }
        let shape = unsafe { sys::llama_device_rows_shape_for(ctx.as_ptr(), 1) };
        if shape.dev.is_null() || shape.n_embd <= 0 {
            return Err(MediaError::InvalidRows);
        }
        Ok(RowLayout {
            shape,
            projector: eye.identity.clone(),
            model: self.0._model.clone(),
        })
    }

    /// Called only by the worker. A failed encode retires its own writes.
    /// A partially initialized allocation is never published.
    pub fn project(
        &mut self,
        mut input: PreparedVisual,
        layout: &RowLayout,
        grant: Hold,
    ) -> Result<ProjectedVisual, MediaError> {
        let eye = &self.0.ctx;
        if !Arc::ptr_eq(&input.projector, &eye.identity) {
            return Err(MediaError::BindingChanged);
        }
        let shape = layout.shape(&input)?;
        let tier = layout.tier()?;
        let rows = grant.allocate(|hold| {
            if hold.tier() != tier || hold.bytes() != shape.bytes {
                return Err(MediaError::InvalidRows);
            }
            let native = NonNull::new(unsafe { sys::llama_device_rows_init(shape.native) })
                .ok_or(MediaError::Allocation)?;
            Ok(NativeRows {
                native,
                model: layout.model.clone(),
            })
        })?;
        let mut at = 0i64;
        for index in input.next..input.next + input.remaining() {
            let chunk = unsafe { sys::mtmd_input_chunks_get(input.chunks.0.as_ptr(), index) };
            if chunk.is_null() {
                return Err(MediaError::MissingChunk);
            }
            if unsafe { sys::mtmd_input_chunk_get_type(chunk) }
                != sys::mtmd_input_chunk_type_MTMD_INPUT_CHUNK_TYPE_IMAGE
            {
                continue;
            }
            if unsafe { sys::mtmd_decode_use_non_causal(eye.ptr.as_ptr(), chunk) } {
                return Err(MediaError::NonCausal);
            }
            let mut writer = if input.writers.is_empty() {
                None
            } else {
                Some(
                    input
                        .writers
                        .get_mut(index)
                        .and_then(Option::as_mut)
                        .and_then(super::FrameSource::take)
                        .ok_or(MediaError::MissingChunk)?,
                )
            };
            let frame = writer.as_mut().map(|w| sys::mtmd_frame {
                write: Some(fill),
                user: std::ptr::from_mut(w).cast(),
            });
            // SAFETY: synchronous encode borrows this writer and the chunk until
            // the device has completed. The destination is still exclusive.
            let status = unsafe {
                sys::mtmd_encode_rows(
                    eye.ptr.as_ptr(),
                    chunk,
                    frame.as_ref().map_or(std::ptr::null(), std::ptr::from_ref),
                    rows.allocation().native.as_ptr(),
                    at,
                )
            };
            if status != sys::mtmd_rows_status_MTMD_ROWS_WRITTEN {
                return Err(MediaError::Project(status as i32));
            }
            let count = unsafe { sys::mtmd_input_chunk_get_n_tokens(chunk) };
            at = at
                .checked_add(i64::try_from(count).map_err(|_| MediaError::InvalidRows)?)
                .ok_or(MediaError::InvalidRows)?;
        }
        if at != shape.native.n_rows {
            return Err(MediaError::InvalidRows);
        }
        Ok(ProjectedVisual {
            input,
            rows: Arc::new(rows),
        })
    }
}

struct Shape {
    native: sys::llama_device_rows_shape,
    bytes: usize,
}

impl RowLayout {
    /// Charge the physical memory backing the consumer's tensor. No device
    /// name matching and no silent downgrade when the device is unknown.
    pub fn tier(&self) -> Result<continuum_blocks::TierKind, MediaError> {
        use continuum_blocks::TierKind;
        // SAFETY: row_layout verified the registry entry and retains its model.
        match unsafe { sys::ggml_backend_dev_type(self.shape.dev) } {
            sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_GPU => Ok(TierKind::Vram),
            sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_IGPU => Ok(TierKind::Unified),
            sys::ggml_backend_dev_type_GGML_BACKEND_DEVICE_TYPE_CPU => Ok(TierKind::Ram),
            _ => Err(MediaError::BindingChanged),
        }
    }

    fn shape(&self, input: &PreparedVisual) -> Result<Shape, MediaError> {
        if !Arc::ptr_eq(&self.projector, &input.projector) {
            return Err(MediaError::BindingChanged);
        }
        let native = sys::llama_device_rows_shape {
            n_rows: i64::from(input.cost.image_rows.get()),
            ..self.shape
        };
        let bytes = unsafe { sys::llama_device_rows_bytes(native) };
        if bytes == 0 {
            return Err(MediaError::InvalidRows);
        }
        Ok(Shape { native, bytes })
    }

    pub fn bytes(&self, input: &PreparedVisual) -> Result<usize, MediaError> {
        Ok(self.shape(input)?.bytes)
    }
}

pub(crate) struct NativeRows {
    pub(super) native: NonNull<sys::llama_device_rows>,
    pub(super) model: Arc<Model>,
}

// SAFETY: only the encoder can mutate rows, before sharing. Native readers are
// counted per context. Each context holds an Arc through its completion.
unsafe impl Send for NativeRows {}
unsafe impl Sync for NativeRows {}

impl Drop for NativeRows {
    fn drop(&mut self) {
        // Every native binding is dominated by an owning reference. A live
        // native reader at last drop would violate that lifetime invariant.
        let freed = unsafe { sys::llama_device_rows_free(self.native.as_ptr()) };
        assert!(
            freed,
            "a device reader outlived its owning context reference"
        );
    }
}

pub(crate) type Rows = Arc<HeldForm<NativeRows>>;

pub struct ProjectedVisual {
    pub(super) input: PreparedVisual,
    pub(super) rows: Rows,
}

impl ProjectedVisual {
    pub fn cost(&self) -> super::FrameCost {
        self.input.cost()
    }
}

pub(crate) fn retire(ctx: NonNull<sys::llama_context>, rows: &mut Option<Rows>) {
    if let Some(reader) = rows {
        if unsafe {
            sys::llama_device_rows_release(ctx.as_ptr(), reader.allocation().native.as_ptr())
        } {
            *rows = None;
        }
    }
}

unsafe extern "C" fn fill(
    user: *mut std::ffi::c_void,
    into: *const sys::mtmd_frame_target,
) -> bool {
    let Some(into) = (unsafe { into.as_ref() }) else {
        return false;
    };
    let Some(backend) = NonNull::new(into.backend) else {
        return false;
    };
    let Some(target) = NonNull::new(into.input) else {
        return false;
    };
    if user.is_null() || into.mean.is_null() || into.stddev.is_null() {
        return false;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let writer = &mut *user.cast::<Box<dyn super::FrameWriter>>();
        writer.write(
            backend,
            target,
            *into.mean.cast::<[f32; 3]>(),
            *into.stddev.cast::<[f32; 3]>(),
        )
    }))
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    #[test]
    fn missing_target_refuses_before_touching_the_writer() {
        assert!(!unsafe { super::fill(std::ptr::null_mut(), std::ptr::null()) });
    }
}
