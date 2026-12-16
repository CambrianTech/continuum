//! A LoRA adapter loaded only after each of its buffers is admitted (`llama_adapter_lora_init_admitted`,
//! CONTINUUM-ENGINE P4a in process): the loader names every buffer it would allocate, the caller admits or refuses
//! each, and a refusal allocates nothing.

use std::ffi::{c_void, CString};
use std::os::raw::c_char;
use std::path::Path;
use std::ptr::NonNull;

use super::{LoraAdapter, Model};
use crate::sys;

/// One buffer the loader would allocate for the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterBuffer {
    pub bytes: u64,
    /// Host memory rather than a device's.
    pub host: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LoraLoadRefused {
    #[error("the adapter path {0} holds a NUL byte")]
    Path(String),
    /// The loader returned nothing: a buffer was refused before allocation, or the file did not load.
    #[error("the adapter at {0} did not load")]
    NotLoaded(String),
}

impl Model {
    /// Load the LoRA at `path` against this model, asking `admit` for every buffer before any is allocated. The same
    /// lifetime rule as [`Model::load_lora`]: the adapter must not outlive the model.
    pub fn load_lora_admitted(&self, path: &Path, admit: &mut dyn FnMut(AdapterBuffer) -> bool) -> Result<LoraAdapter, LoraLoadRefused> {
        let shown = path.display().to_string();
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| LoraLoadRefused::Path(shown.clone()))?;
        let mut admit = admit;
        let raw = unsafe {
            sys::llama_adapter_lora_init_admitted(self.ptr.as_ptr(), c_path.as_ptr(), Some(admitted), std::ptr::from_mut(&mut admit).cast())
        };
        NonNull::new(raw).map(|ptr| LoraAdapter { ptr }).ok_or(LoraLoadRefused::NotLoaded(shown))
    }
}

unsafe extern "C" fn admitted(_device: *const c_char, _buffer_type: *const c_char, bytes: usize, host: bool, data: *mut c_void) -> bool {
    // A panic must never unwind into native code; one refuses the buffer, so nothing is allocated unadmitted.
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let admit = unsafe { &mut *data.cast::<&mut dyn FnMut(AdapterBuffer) -> bool>() };
        admit(AdapterBuffer { bytes: bytes as u64, host })
    })) {
        Ok(admitted) => admitted,
        Err(_) => false,
    }
}
