//! Metal: the fork's encoder replay counts (ggml-metal.h `ggml_backend_metal_replay_counts`).

use super::EncodeCounts;
use crate::sys;

pub(super) fn counts() -> Option<EncodeCounts> {
    // SAFETY: reads process-wide atomic counters; no arguments, no state.
    let counts = unsafe { sys::ggml_backend_metal_replay_counts() };
    Some(EncodeCounts {
        replayed: counts.replayed,
        unrecorded: counts.unrecorded,
        other_graph: counts.other_graph,
        buffers_freed: counts.buffers_freed,
        frees: counts.frees,
    })
}
