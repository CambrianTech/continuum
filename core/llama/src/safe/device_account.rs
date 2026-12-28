//! What one context holds on its device, by owner, beside the device's own total (the fork's
//! `llama_context_device_account`). A relaunch that does not free the context before it reads as `allocated` growing
//! by one context; parked minds' memory reads as what the total holds beyond every live context.

use super::Context;
use crate::sys;

/// One context's device memory, by owner, and its device's total and working set, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceAccount {
    pub working_set: u64,
    pub allocated: u64,
    pub model: u64,
    pub context: u64,
    pub compute: u64,
}

impl Context<'_> {
    /// Her device's account; `None` where the device says nothing of its allocations (the CPU, CUDA until it does).
    pub fn device_account(&self) -> Option<DeviceAccount> {
        let mut out = sys::llama_device_account { working_set: 0, allocated: 0, model: 0, context: 0, compute: 0 };
        // SAFETY: `self` is a live context; the fork writes `out` only when it answers.
        let said = unsafe { sys::llama_context_device_account(self.ptr.as_ptr(), &mut out) };
        said.then_some(DeviceAccount {
            working_set: out.working_set as u64,
            allocated: out.allocated as u64,
            model: out.model as u64,
            context: out.context as u64,
            compute: out.compute as u64,
        })
    }
}
