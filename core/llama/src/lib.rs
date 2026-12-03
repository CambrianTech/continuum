//! llama — our owned substrate for local LLM inference.
//!
//! Vendors llama.cpp as a git submodule, builds it via cmake, exposes a safe
//! Rust API. One binary, no external process, cross-platform via features.
//!
//! Features:
//!   - `metal`: Apple Silicon GPU (Mac) — REQUIRED on macOS
//!   - `cuda`: NVIDIA GPU (Linux + Windows/WSL)
//!   - default: CPU with BLAS

// ── Compile-time guard: no silent CPU-only Mac builds ─────────────────
// If you build this crate on macOS without `--features metal`, llama.cpp
// is compiled with GGML_METAL=OFF (per build.rs). That produces a library
// that SILENTLY FALLS BACK to CPU inference regardless of what
// `n_gpu_layers` is set to at runtime — no warning, no error, just a CPU
// model that runs ~20× slower than it should (12 tok/s instead of 60+
// tok/s on M-class Metal). This class of bug cost roughly a week of
// debugging (2026-04) because the runtime config path LOOKS correct:
// the Rust code passes `n_gpu_layers = -1` faithfully all the way through
// the FFI, but Metal simply doesn't exist in the compiled static library.
//
// Fail LOUD at compile time. Any Mac build path (cargo, Dockerfile, CI
// matrix, `npm start`) that reaches here without the feature flag now
// errors out with a clear message instead of shipping a broken binary.
// If you genuinely need CPU-only on macOS (rare — testing harness, x86
// cross-compile), delete this guard deliberately with a commit message
// justifying it. Don't silently pass a flag that removes it.
//
// `mac-cpu-only` feature is the declared opt-in for Intel Macs, where the CPU is the
// fastest backend that works. Measured on the IntelMac (MacBookPro15,1, 2026-12-02,
// Qwen3.5-0.8B Q4_K_M, the llama bench, release, fork 70873b788):
//   - AMD Radeon Pro 560X via Metal: deadlocks inside Apple's AMD driver on its first
//     allocation (newCommandQueue -> AMDMTLBronzeDriver amdMtlBronzeLazyInit ->
//     amdMtlAllocateBuffer -> IOConnectCallMethod), uninterruptible and unkillable; the
//     same hang first seen 2026-06-01 (#129). MoltenVK runs on that driver too.
//   - Intel UHD 630 via Metal: works, gen 10.3 tok/s, prefill 18.6 tok/s, about 1.5 GB
//     working set.
//   - CPU: gen 19.6 tok/s, prefill 54.4 tok/s.
// Production Apple Silicon builds still hit the error if `metal` is omitted.
#[cfg(all(target_os = "macos", not(feature = "metal"), not(feature = "mac-cpu-only")))]
compile_error!(
    "\n\n\
     ===================================================================\n\
      llama crate built on macOS WITHOUT `--features metal`\n\
     ===================================================================\n\
     \n\
      This produces a CPU-ONLY build: llama.cpp compiled with\n\
      GGML_METAL=OFF. Token generation will run on CPU regardless of\n\
      `n_gpu_layers = -1` because Metal kernels are not in the binary.\n\
      Expect ~20x slowdown (12 tok/s instead of 60-100+ tok/s).\n\
     \n\
      FIX: pass `--features metal` on the crate you are checking, when\n\
      that crate depends on llama (its Cargo.toml lists a `metal` feature).\n\
      Example:  cargo check -p continuum-engine --features metal\n\
      On an Intel Mac (x86_64), where Metal hangs at device init, use\n\
      the published CPU profile instead:  --features llama/mac-cpu-only\n\
     \n\
      A crate that does NOT depend on llama (e.g. continuum-tool-protocol,\n\
      continuum-base) has no `metal` feature and never reaches this error:\n\
      check it plainly:  cargo check -p continuum-tool-protocol\n\
      Until a llama-dependent crate passes with `--features metal`, code\n\
      that crate uses has NOT been checked.\n\
     ===================================================================\n"
);

pub mod sys {
    #![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, dead_code)]
    include!(concat!(env!("OUT_DIR"), "/bindings.rs"));
}

mod mtmd;
mod mmproj_quote;
mod safe;
mod decode_boundary;
pub use mtmd::{MediaKind, MtmdContext, MtmdEvalParams};
pub use mmproj_quote::{quote_mmproj, ImageSize, MediaCountRefused, MediaCounter, MmprojQuote, MmprojQuoteRefused};
pub use safe::*;
