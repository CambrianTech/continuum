//! What Metal keeps for an opening and for a plan (`Registers`): the buffer over a whole mapping, made once and bound
//! at each view's offset, and the buffer over a plan's tables. On unified memory both are the host's pages wrapped
//! where they lie, so nothing is uploaded; a run binds them and wraps only what belongs to that run alone.

use std::ptr::NonNull;

use metal::Buffer;

use super::Metal;
use crate::Coefficients;
use crate::{Refused, Registers};

// SAFETY: the Metal device owns a single address space across its queues.
// The retained buffers keep that device live for the binding's lifetime.
unsafe impl Registers for Metal {
    type Registered = Buffer;
    type Tables = Buffer;

    /// The adapter's registry id: one address space whichever queue encodes on it.
    fn device_id(&self) -> u64 {
        self.device.registry_id()
    }

    unsafe fn register(&self, base: NonNull<u8>, bytes: usize) -> Result<Buffer, Refused> {
        self.view(base, bytes)
    }

    unsafe fn tables(&self, plan: &Coefficients) -> Result<Buffer, Refused> {
        let tables = plan.table_region();
        self.view(tables.as_ptr(), tables.len())
    }
}

/// A buffer a step binds: kept by its opening or plan across runs, or wrapped for this run alone.
pub(super) enum Bound<'a> {
    Kept(&'a Buffer),
    Run(Buffer),
}

impl Bound<'_> {
    pub(super) fn buffer(&self) -> &metal::BufferRef {
        match self {
            Self::Kept(buffer) => buffer,
            Self::Run(buffer) => buffer,
        }
    }
}
