//! Unix adapter for elevated teardown authority.
//!
//! The platform has no consent boundary to borrow termination privilege through; the core
//! runs as another user with its own authority. All elevated requests are refused with a
//! typed error so callers can distinguish this from other failure modes.

use super::{TeardownError, Path};

pub async fn request_elevated(_pid: i32, _install_dir: &str) -> Result<(), TeardownError> {
    Err(TeardownError::NoConsentBoundary(0))
}

pub async fn execute_elevated<F, Fut, V>(
    _plan_path: &Path,
    _plan_sha: &str,
    _drain: F,
    _verify_target: V,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
    V: FnOnce(&super::TeardownPlan, &str) -> Result<(), TeardownError>,
{
    Err(TeardownError::NotElevatedOnThisPlatform)
}

pub fn has_teardown_authority(_pid: i32) -> Result<(), String> {
    // Unix teardown needs no borrowed privilege — authority is implicit.
    Ok(())
}

pub async fn installed_core_dir() -> Result<String, TeardownError> {
    Err(TeardownError::NotElevatedOnThisPlatform)
}
