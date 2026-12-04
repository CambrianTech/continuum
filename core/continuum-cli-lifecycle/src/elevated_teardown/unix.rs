//! Unix stub for elevated teardown — not needed on POSIX systems.
//!
//! On Unix there is no privilege boundary between the CLI and the core process;
//! `kill(pid, SIGTERM)` works without elevation. The teardown path in stop.rs
//! uses the ordinary drain-and-exit rail which does not require escalation.

use std::path::Path;

use crate::elevated_teardown::TeardownPlan;

pub async fn request_elevated_teardown(
    _pid: i32,
    _install_dir: &str,
) -> Result<(), String> {
    Err("elevation is not needed on Unix platforms — the ordinary teardown path suffices".to_string())
}

pub async fn teardown_elevated<F, Fut>(
    _plan_path: &Path,
    _plan_sha: &str,
    _drain: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    Err("elevation is not needed on Unix platforms — the ordinary teardown path suffices".to_string())
}
