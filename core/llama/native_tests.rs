//! The build script's own parts, tested with no engine compiled: `rustc --edition 2021 --test core/llama/native_tests.rs`.

mod cpu_target;
mod msvc_cache;
mod native_output;
