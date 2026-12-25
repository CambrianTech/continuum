//! Translate native decode exceptions before they can unwind across Rust.
use crate::{sys, DecodeRefusal};
use std::ffi::{c_char, CStr};

extern "C" {
    fn continuum_llama_decode(
        ctx: *mut sys::llama_context,
        batch: sys::llama_batch,
        result: *mut i32,
        error: *mut c_char,
        capacity: usize,
    ) -> i32;
}

pub(crate) unsafe fn decode(
    ctx: *mut sys::llama_context,
    batch: sys::llama_batch,
) -> Result<(), DecodeRefusal> {
    // Bounded diagnostics only; native compute inputs are unchanged.
    let mut error = [0 as c_char; 512];
    let mut result = 0;
    let exception =
        unsafe { continuum_llama_decode(ctx, batch, &mut result, error.as_mut_ptr(), error.len()) };
    outcome(exception, result, &error)
}

fn outcome(exception: i32, result: i32, error: &[c_char]) -> Result<(), DecodeRefusal> {
    if exception == 0 {
        return if result == 0 { Ok(()) } else { Err(DecodeRefusal::from_code(result)) };
    }
    // The native guard writes with snprintf into a nonempty, zero-initialized buffer.
    let message = unsafe { CStr::from_ptr(error.as_ptr()) }.to_string_lossy();
    Err(DecodeRefusal::Threw(message.into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    extern "C" {
        fn continuum_decode_boundary_test(
            kind: i32,
            result: *mut i32,
            error: *mut c_char,
            capacity: usize,
        ) -> i32;
    }
    #[test]
    fn native_exceptions_are_errors_and_native_status_is_preserved() {
        for kind in 0..4 {
            let mut error = [0 as c_char; 512];
            let mut result = 0;
            let exception = unsafe {
                continuum_decode_boundary_test(kind, &mut result, error.as_mut_ptr(), error.len())
            };
            let value = outcome(exception, result, &error);
            if kind == 0 {
                assert_eq!(value, Err(DecodeRefusal::Failed(2)));
            } else {
                assert!(matches!(value, Err(DecodeRefusal::Threw(message)) if !message.is_empty()));
            }
        }
    }

    // Text and image batches have identical native status semantics. A
    // shortage can be relieved, a failed backend must be recreated.
    #[test]
    fn native_status_distinguishes_pressure_from_device_failure() {
        assert_eq!(outcome(0, 0, &[]), Ok(()));
        assert_eq!(outcome(0, 1, &[]), Err(DecodeRefusal::NoRoom));
        assert_eq!(outcome(0, -3, &[]), Err(DecodeRefusal::ComputeFailed));
    }
}

#[repr(C)]
pub(crate) struct VisualBatch {
    pub chunk: *const sys::mtmd_input_chunk,
    pub rows: *mut sys::llama_device_rows,
    pub first: i32,
    pub count: i32,
    pub local: u32,
    pub start: sys::llama_pos,
    pub seq: sys::llama_seq_id,
    pub logits: i32,
}

pub(crate) unsafe fn visual(
    ctx: *mut sys::llama_context,
    batch: &VisualBatch,
) -> Result<(), DecodeRefusal> {
    extern "C" {
        fn continuum_visual_decode(
            ctx: *mut sys::llama_context,
            batch: *const VisualBatch,
            result: *mut i32,
            error: *mut c_char,
            capacity: usize,
        ) -> i32;
    }
    let mut error = [0 as c_char; 512];
    let mut result = 0;
    let exception = unsafe {
        continuum_visual_decode(ctx, batch, &mut result, error.as_mut_ptr(), error.len())
    };
    outcome(exception, result, &error)
}
