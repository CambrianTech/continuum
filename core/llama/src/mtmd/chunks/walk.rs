use super::{sys, MediaError, PreparedVisual};
use crate::{Context, MtmdEvalParams, Pos};

/// The driver retains the sequence and its cursor while another mind runs.
/// A failed step consumes the cursor. The driver must rewind any partial KV writes.
#[must_use]
pub struct VisualWalk {
    input: PreparedVisual,
    params: MtmdEvalParams,
    offset: super::layout::Offset,
}
/// Native row intervals relative to this input and absolute logical positions.
/// The span is submitted until the ordinary engine completion fence lands.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualSpan {
    pub chunk: usize,
    /// Identifies the source without extending texture residency. Text
    /// and image files without a native surface carry no capture identity.
    pub frame: Option<super::FrameView>,
    pub rows: std::ops::Range<u32>,
    pub image_rows: Option<std::ops::Range<u32>>,
    pub positions: std::ops::Range<Pos>,
}

#[must_use]
pub enum VisualProgress {
    Yield(VisualWalk),
    Complete(Pos),
}
impl PreparedVisual {
    pub fn bind(self, params: MtmdEvalParams) -> Result<VisualWalk, MediaError> {
        if params.n_batch <= 0 || params.seq_id < 0 {
            return Err(MediaError::InvalidBatch);
        }
        let offset = super::layout::Offset::new(params.n_past, self.cost)?;
        Ok(VisualWalk {
            input: self,
            offset,
            params,
        })
    }
}
impl VisualWalk {
    /// Retarget a yielded walk after the residency owner successfully moved
    /// its prefix. The next step checks the sequence against the context.
    pub fn rebind(&mut self, seq_id: i32) -> Result<(), MediaError> {
        if seq_id < 0 {
            return Err(MediaError::InvalidBatch);
        }
        self.params.seq_id = seq_id;
        Ok(())
    }

    /// One native chunk. The projector's output buffer is exclusive for this step only.
    pub fn step(
        mut self,
        eye: &mut super::super::VisualProjector,
        ctx: &mut Context<'_>,
    ) -> Result<(VisualSpan, VisualProgress), MediaError> {
        let projector = &eye.0.ctx;
        if !std::sync::Arc::ptr_eq(&self.input.projector, &projector.identity)
            || unsafe { sys::llama_get_model(ctx.as_ptr()) }
                != projector.model.as_ptr().cast_const()
        {
            return Err(MediaError::BindingChanged);
        }
        let p = &mut self.params;
        if p.seq_id as u32 >= unsafe { sys::llama_n_seq_max(ctx.as_ptr()) }
            || p.n_batch as u32 > unsafe { sys::llama_n_batch(ctx.as_ptr()) }
        {
            return Err(MediaError::InvalidBatch);
        }
        let last = self.input.remaining() == 1;
        let super::layout::Part {
            native: chunk,
            span,
            ..
        } = self
            .input
            .part(self.input.next, p.n_past, &self.offset, last)?;
        let expected = span.positions.end;
        let mut actual = p.n_past.native();
        let image = span.image_rows.is_some();
        let rc = if image && !self.input.writers.is_empty() {
            let mut writer = self
                .input
                .writers
                .get_mut(self.input.next)
                .and_then(Option::take)
                .ok_or(MediaError::MissingChunk)?;
            // SAFETY: native code calls synchronously, never stores either pointer.
            unsafe {
                let status = sys::mtmd_encode_frame(
                    projector.ptr.as_ptr(),
                    chunk,
                    Some(fill),
                    std::ptr::from_mut(&mut writer).cast(),
                );
                // The graph and its error guard have retired this read. Keep
                // other readers alive through their own leases, never this walk.
                drop(writer);
                if status != 0 {
                    return Err(MediaError::Evaluate(status));
                }
                let data = sys::mtmd_get_output_embd(projector.ptr.as_ptr());
                if data.is_null() {
                    return Err(MediaError::InvalidRows);
                }
                sys::mtmd_helper_decode_image_chunk(
                    projector.ptr.as_ptr(),
                    ctx.as_ptr(),
                    chunk,
                    data,
                    p.n_past.native(),
                    p.seq_id,
                    p.n_batch,
                    &mut actual,
                    None,
                    std::ptr::null_mut(),
                )
            }
        } else {
            unsafe {
                sys::mtmd_helper_eval_chunk_single(
                    projector.ptr.as_ptr(),
                    ctx.as_ptr(),
                    chunk,
                    p.n_past.native(),
                    p.seq_id,
                    p.n_batch,
                    last && p.logits_last,
                    &mut actual,
                )
            }
        };
        if rc != 0 {
            return Err(MediaError::Evaluate(rc));
        }
        if actual != expected.native() {
            return Err(MediaError::InvalidPositions);
        }
        p.n_past = expected;
        self.offset.accept(&span);
        self.input.next += 1;
        if last {
            Ok((span, VisualProgress::Complete(expected)))
        } else {
            Ok((span, VisualProgress::Yield(self)))
        }
    }
}

unsafe extern "C" fn fill(
    user: *mut std::ffi::c_void,
    backend: sys::ggml_backend_t,
    target: *mut sys::ggml_tensor,
    mean: *const f32,
    stddev: *const f32,
) -> bool {
    let Some(backend) = std::ptr::NonNull::new(backend) else {
        return false;
    };
    let Some(target) = std::ptr::NonNull::new(target) else {
        return false;
    };
    if user.is_null() || mean.is_null() || stddev.is_null() {
        return false;
    }
    // SAFETY: the caller lends an exclusive writer and the model's two RGB triplets.
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
        let writer = &mut *user.cast::<Box<dyn super::FrameWriter>>();
        writer.write(
            backend,
            target,
            *mean.cast::<[f32; 3]>(),
            *stddev.cast::<[f32; 3]>(),
        )
    }))
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_graph_refuses_before_lending_any_device_memory() {
        // Exercises the linked fork ABI, including rejection before the writer.
        use std::ptr::{null, null_mut};
        let status = unsafe { sys::mtmd_encode_frame(null_mut(), null(), Some(fill), null_mut()) };
        assert_ne!(status, 0);
        assert!(!unsafe { fill(null_mut(), null_mut(), null_mut(), null(), null()) });
    }
}
