//! Unix stub for elevated teardown.
//!
//! Unix has no equivalent to Windows RunAs consent — the core runs as another user with its own
//! authority, so there is no borrowed privilege to obtain. Both public functions return errors
//! that clearly describe why elevated teardown cannot proceed on this platform.

use std::path::Path;

use super::{TeardownError, TeardownPlan};

pub async fn request_elevated(_pid: i32, _install_dir: &str) -> Result<(), TeardownError> {
    Err(TeardownError::NoConsentBoundary(0))
}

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

