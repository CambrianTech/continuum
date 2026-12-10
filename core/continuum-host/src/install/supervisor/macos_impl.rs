//! Platform-specific supervisor installation implementation for macOS (launchd).

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::ArmReport;

/// Install the supervisor on macOS via launchd.
pub async fn install_supervisor(check: bool, user: bool) -> Result<ArmReport, String> {
    // This function delegates to the existing macOS supervisor_install logic.
    // The actual implementation is in continuum-core's launchd module,
    // but we call it through this adapter so install.rs has no cfg.
    Err("macOS supervisor install: implementation delegated to core".to_string())
}

/// Uninstall the supervisor on macOS.
pub async fn uninstall() -> Result<(), String> {
    Err("macOS uninstall: implementation delegated to core".to_string())
}

/// Supervisor status check on macOS.
pub async fn supervisor_status(crash_test: bool) -> Result<(), String> {
    let _ = crash_test;
    Err("supervisor-status: implementation delegated to core".to_string())
}
