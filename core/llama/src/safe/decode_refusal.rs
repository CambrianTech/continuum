//! Why `llama_decode` did not run a batch, by its own return codes.

/// A refused decode, typed by what the caller can do about it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeRefusal {
    /// The memory has no room for the batch (code 1). In a pool several minds share, another mind paged
    /// out makes room; nothing of the batch was decoded.
    #[error("llama_decode: no room in the memory for the batch")]
    NoRoom,
    /// The device failed the graph's compute (code -3, `GGML_STATUS_FAILED`). A backend that fails a
    /// command stays failed: ggml-metal answers every later compute with "in error state from a
    /// previous command buffer failure - recreate the backend to recover" (the IntelMac's Radeon,
    /// 2026-12-05 05:09Z: 264 refused decodes in 3 minutes on one context). No step runs on this
    /// context again; its engine is recreated.
    #[error("llama_decode: the device failed the compute; its backend must be recreated")]
    ComputeFailed,
    /// A labelled step in the batch was refused by the optimizer (code 3; `llama_opt_failure` says why, and the
    /// epoch stopped). The context and its device are sound: the lesson failed, serving goes on (the M5,
    /// 2026-12-12 13:56Z: read as a failed device, one refused backward pass stopped every mind's serving).
    #[error("llama_decode: the batch's labelled step was refused; the lesson stopped, the device is sound")]
    LessonRefused,
    /// Any other code: aborted (2), an invalid batch (-1), or fatal (< -1).
    #[error("llama_decode returned {0}")]
    Failed(i32),
    /// The native call threw; its message, bounded.
    #[error("llama_decode threw: {0}")]
    Threw(String),
}

impl DecodeRefusal {
    pub(crate) fn from_code(rc: i32) -> Self {
        match rc {
            1 => Self::NoRoom,
            3 => Self::LessonRefused,
            -3 => Self::ComputeFailed,
            other => Self::Failed(other),
        }
    }
}

impl From<DecodeRefusal> for String {
    fn from(refusal: DecodeRefusal) -> Self {
        refusal.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the device's failure read as an ordinary fatal code. `GGML_STATUS_FAILED` comes back from
    // llama_decode as -3 (llama-context.cpp: `case GGML_STATUS_FAILED: return -3`); only that code ends the engine; a refused
    // lesson (3) never does.
    #[test]
    fn only_a_failed_compute_reads_as_the_device_failing() {
        assert_eq!(DecodeRefusal::from_code(-3), DecodeRefusal::ComputeFailed);
        assert_eq!(DecodeRefusal::from_code(1), DecodeRefusal::NoRoom);
        assert_eq!(DecodeRefusal::from_code(-2), DecodeRefusal::Failed(-2));
        assert_eq!(DecodeRefusal::from_code(2), DecodeRefusal::Failed(2));
        // regression for 2026-12-12 13:56Z: a refused lesson read as a failed device stopped serving
        assert_eq!(DecodeRefusal::from_code(3), DecodeRefusal::LessonRefused);
    }
}
