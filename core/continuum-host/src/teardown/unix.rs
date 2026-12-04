//! Unix adapter for elevated teardown authority.
//!
//! The platform has no consent boundary to borrow termination privilege through; the core
//! runs as another user with its own authority. All elevated requests are refused with a
//! typed error so callers can distinguish this from other failure modes.

use super::{TeardownError, Path};

/// Unix implementation of request_elevated: always fails because there is no consent boundary.
pub async fn request_elevated(pid: i32, _install_dir: &str) -> Result<(), TeardownError> {
    Err(TeardownError::NoConsentBoundary(pid))
}

/// Unix implementation of execute_elevated: always fails because elevation is not needed.
pub async fn execute_elevated<F, Fut>(
    _plan_path: &Path,
    _plan_sha: &str,
    _drain: F,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    Err(TeardownError::NotElevatedOnThisPlatform)
}
