use super::slice::{Output, Slice};
use super::{sys, MediaError, PreparedVisual};
use crate::{Context, MtmdEvalParams, Pos};

/// The driver retains the sequence and its cursor while another mind runs.
/// A failed step consumes the cursor. The driver must rewind any partial KV writes.
#[must_use]
pub struct VisualWalk {
    rows: super::Rows,
    consumed: u32,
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
    pub frame: Option<continuum_frame::FrameView>,
    pub rows: std::ops::Range<u32>,
    pub image_rows: Option<std::ops::Range<u32>>,
    pub positions: std::ops::Range<Pos>,
}

#[must_use]
pub struct VisualVisit {
    /// Only rows submitted on this visit, even when finishing a longer span.
    pub rows: std::ops::Range<u32>,
    pub progress: VisualProgress,
}

#[must_use]
pub enum VisualProgress {
    /// Rows in this chunk are still landing. Do not publish a span yet.
    Partial(VisualWalk),
    Yield(VisualWalk, VisualSpan),
    Complete(Pos, VisualSpan),
}
impl super::ProjectedVisual {
    pub fn bind(self, params: MtmdEvalParams) -> Result<VisualWalk, MediaError> {
        if params.n_batch <= 0 || params.seq_id < 0 {
            return Err(MediaError::InvalidBatch);
        }
        let offset = super::layout::Offset::new(params.n_past, self.input.cost)?;
        Ok(VisualWalk {
            input: self.input,
            rows: self.rows,
            consumed: 0,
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

    /// Submit at most one batch. Only the completion owner may publish a
    /// completed span. The physical cursor advances inside long images and
    /// wrappers without losing the logical origin for rotary positions.
    pub fn step(
        mut self,
        ctx: &mut Context<'_>,
        grant: std::num::NonZeroU32,
    ) -> Result<VisualVisit, MediaError> {
        let raw = ctx.as_ptr();
        if unsafe { sys::llama_get_model(raw) }
            != self.rows.allocation().model.as_ptr().cast_const()
        {
            return Err(MediaError::BindingChanged);
        }
        if ctx.visual_rows.is_some() {
            return Err(MediaError::ReaderBusy);
        }
        let p = &self.params;
        if p.seq_id as u32 >= unsafe { sys::llama_n_seq_max(raw) }
            || p.n_batch as u32 > unsafe { sys::llama_n_batch(raw) }
        {
            return Err(MediaError::InvalidBatch);
        }
        let last = self.input.remaining() == 1;
        let part = self
            .input
            .part(self.input.next, p.n_past, &self.offset, last)?;
        let output = if last && p.logits_last {
            Output::Last
        } else {
            Output::None
        };
        let source = part
            .span
            .image_rows
            .clone()
            .unwrap_or(0..part.span.rows.end - part.span.rows.start);
        let slice = Slice::next(
            source,
            self.consumed,
            grant.get().min(p.n_batch as u32),
            output,
        )
        .ok_or(MediaError::InvalidRows)?;
        let visit = slice
            .physical(&part.span.rows)
            .ok_or(MediaError::InvalidRows)?;
        let rows = if part.span.image_rows.is_some() {
            ctx.visual_rows = Some(self.rows.clone());
            self.rows.allocation().native.as_ptr()
        } else {
            std::ptr::null_mut()
        };
        let request = crate::decode_boundary::VisualBatch {
            chunk: part.native,
            rows,
            first: slice.source.start,
            count: slice.source.end - slice.source.start,
            local: self.consumed,
            start: p.n_past.native(),
            seq: p.seq_id,
            logits: slice.logits.unwrap_or(-1),
        };
        // SAFETY: the list lives through the call. The context retains the
        // device allocation until its own completion, including cancellation.
        let result = unsafe { crate::decode_boundary::visual(raw, &request) };
        if let Err(cause) = result {
            ctx.synchronize();
            return Err(MediaError::NativeBatch(cause));
        }
        let span = part.span;
        if !slice.complete {
            self.consumed = slice.local.end as u32;
            return Ok(VisualVisit {
                rows: visit,
                progress: VisualProgress::Partial(self),
            });
        }
        self.consumed = 0;
        self.params.n_past = span.positions.end;
        self.offset.accept(&span);
        self.input.next += 1;
        let progress = if last {
            VisualProgress::Complete(span.positions.end, span)
        } else {
            VisualProgress::Yield(self, span)
        };
        Ok(VisualVisit {
            rows: visit,
            progress,
        })
    }
}
