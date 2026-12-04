//! Cross-platform wrappers for elevated teardown operations.
//!
//! These functions exist so that stop.rs can call them unconditionally
//! without any `#[cfg]` attribute blocks in its own body. Platform-specific
//! behavior is determined at runtime via the `cfg!()` macro, which expands
//! to a boolean literal — no compile-time branches, no dead-code attributes.

use std::path::Path;

/// Cross-platform wrapper around elevated teardown.
///
/// Windows: calls through to the real `elevated_teardown::teardown_elevated`.
/// Non-Windows: returns an error explaining that elevation is a Windows-only concept.
pub(crate) async fn call_teardown_elevated<F, Fut>(
    plan_path: &Path,
    plan_sha: &str,
    drain: F,
) -> Result<(), String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    if cfg!(windows) {
        super::elevated_teardown::teardown_elevated(plan_path, plan_sha, drain).await
    } else {
        let _ = (plan_path, plan_sha);
        Err("stop --elevated is the Windows consent child; this platform's teardown needs no borrowed privilege".to_string())
    }
}

/// Cross-platform wrapper around install-time elevated teardown request.
///
/// Windows: calls through to `elevated_teardown::request_elevated_teardown`.
/// Non-Windows: returns an error explaining that there is no consent boundary.
pub(crate) async fn call_request_elevated_teardown(
    pid: i32,
    install_dir: &str,
) -> Result<(), String> {
    if cfg!(windows) {
        super::elevated_teardown::request_elevated_teardown(pid, install_dir).await
    } else {
        Err(format!(
            "install: no teardown authority over pid {pid}, and this platform has no \
             consent boundary to borrow one through — the core runs as another user"
        ))
    }
}
