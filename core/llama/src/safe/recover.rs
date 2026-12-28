//! A context whose compute failed on its device computes again (the fork's `llama_context_failed` and
//! `llama_context_recover`; SHARED-RESOURCES.md, "A need bubbles up"). A failed command buffer (out of memory) leaves
//! every buffer and every mind's storage valid; only the failed graph's writes are untrusted, so the caller rewinds the
//! minds it stepped and makes room before it steps again. No relaunch, no handover.

use super::Context;
use crate::sys;

/// What a recovery left: the context computes again, or its device still refuses it (the need goes up a level).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovery {
    Computes,
    StillFailed,
}

impl Context<'_> {
    /// Whether a compute this context submitted failed on its device since it last recovered. Read after
    /// [`Context::synchronize`], which reports nothing: the step that failed is the one just waited for.
    pub fn failed(&self) -> bool {
        // SAFETY: `self` is a live context; the call only reads its backends' state.
        unsafe { sys::llama_context_failed(self.ptr.as_ptr()) }
    }

    /// Its backends drop the failed work and compute again; its memory and every mind's storage are kept.
    pub fn recover(&mut self) -> Recovery {
        // SAFETY: `self` is a live context, borrowed mutably so no decode runs beside the recovery.
        let recovered = unsafe { sys::llama_context_recover(self.ptr.as_ptr()) };
        match recovered && !self.failed() {
            true => Recovery::Computes,
            false => Recovery::StillFailed,
        }
    }
}
