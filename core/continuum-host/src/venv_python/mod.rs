//! The interpreter of a virtualenv — one capability whose spelling differs by OS, so the
//! difference lives here and nowhere else (this crate's contract: `mod.rs` holds the logic
//! once, `unix.rs`/`windows.rs` only the calls that differ).
//!
//! `uv venv` creates a native environment on both families; what differs is where the
//! interpreter it made sits inside it. Callers (the SWE-bench grader's env cache first among
//! them) ask for the interpreter and never spell an OS branch in their own logic — that is
//! the whole of os_branches_in_logic's demand, and the reason this module exists rather than
//! a `cfg!` left interleaved where the path is used.

use std::path::{Path, PathBuf};

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The python interpreter of the virtualenv rooted at `env_dir`. One path for every use —
/// cache reuse and initial installation must agree on it, or a cached env is adopted as
/// pointing somewhere it does not.
pub fn interpreter(env_dir: &Path) -> PathBuf {
    env_dir.join(os::INTERPRETER_SUBPATH)
}