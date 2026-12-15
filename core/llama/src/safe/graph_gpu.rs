//! The last graph a context's device completed, on the device's own clock (the fork's `llama_last_graph_gpu`): how
//! long its work ran, its span, and how long the device sat idle before it. It splits a step's wall time on the device
//! into work and waiting, so a slow step says which it was (`persona.engine.step_split`).

use std::time::Duration;

use super::Context;
use crate::sys;

/// One completed graph's device times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphGpu {
    /// Its work, summed over its command buffers.
    pub busy: Duration,
    /// Its first start to its last end.
    pub span: Duration,
    /// The device idle between the previous graph's end and its start.
    pub gap: Duration,
}

impl Context<'_> {
    /// The last graph this context's device completed. Read after the step landed (its logits read or the context
    /// synchronized); `None` where no backend times its graphs (the CPU; CUDA until it does) or none completed yet.
    pub fn last_graph_gpu(&self) -> Option<GraphGpu> {
        let (mut busy, mut span, mut gap) = (0i64, 0i64, 0i64);
        // SAFETY: `self` is a live context; the call only reads its backends' last timings into the three locals.
        let known = unsafe { sys::llama_last_graph_gpu(self.ptr.as_ptr(), &mut busy, &mut span, &mut gap) };
        if !known {
            return None;
        }
        Some(GraphGpu {
            busy: Duration::from_micros(u64::try_from(busy).ok()?),
            span: Duration::from_micros(u64::try_from(span).ok()?),
            gap: Duration::from_micros(u64::try_from(gap).ok()?),
        })
    }
}
