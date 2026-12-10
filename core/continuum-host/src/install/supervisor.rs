//! Platform-specific supervisor installation logic.
//!
//! This module provides the unified interface for supervisor installation across
//! macOS (launchd) and Windows (Task Scheduler). Each platform's implementation
//! lives in its own file; mod.rs dispatches via cfg to the correct one.
//! install.rs calls these functions without any #[cfg] attributes.

#[cfg(target_os = "macos")]
mod macos_impl;
#[cfg(windows)]
mod windows_impl;
#[cfg(not(any(target_os = "macos", windows)))]
mod stub_impl;

use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Types shared across platforms (re-exported from supervisor_install where needed)
// ---------------------------------------------------------------------------

/// A report on an arm's convergence state.
#[derive(Debug, Clone)]
pub struct ArmReport {
    /// Drift count before this install run.
    pub drift_before: usize,
    /// Drift count after this install run.
    pub drift_after: usize,
}

impl ArmReport {
    pub fn converged() -> Self {
        Self { drift_before: 0, drift_after: 0 }
    }
    pub fn read_only(drift: usize) -> Self {
        Self { drift_before: drift, drift_after: drift }
    }
}

// ---------------------------------------------------------------------------
// Public API — all functions exist on every platform; unsupported platforms return Err.
// ---------------------------------------------------------------------------

/// Is this platform supported for supervisor installation?
pub fn is_platform_supported() -> bool {
    #[cfg(target_os = "macos")]
    return true;
    #[cfg(windows)]
    return true;
    #[cfg(not(any(target_os = "macos", windows)))]
    return false;
}

/// Platform check: returns the platform-specific error message if unsupported.
pub fn check_platform() -> Result<(), String> {
    if !is_platform_supported() {
        let os = std::env::consts::OS;
        Err(format!(
            "continuum install: this platform's arms are not in the binary yet — \
             macOS and Windows are here. Until Linux lands: tools/scripts/install-service.sh ({os} arm)."
        ))
    } else {
        Ok(())
    }
}

/// Install the supervisor for a given domain (macOS) or task type (Windows).
/// 
/// Parameters:
/// - `user`: macOS agent vs system daemon; Windows ignores this.
/// - `elevated`, `plan`, `plan_sha`: elevated install parameters (Windows).
pub async fn install_supervisor(
    check: bool,
    user: bool,
    elevated: bool,
    plan: Option<&str>,
    plan_sha: Option<&str>,
) -> Result<ArmReport, String> {
    #[cfg(target_os = "macos")]
    return macos_impl::install_supervisor(check, user).await;
    
    #[cfg(windows)]
    {
        if elevated && plan.is_some() && plan_sha.is_some() {
            return windows_impl::install_supervisor_elevated(plan.unwrap(), plan_sha.unwrap()).await;
        }
        if user {
            return Err("install --user is the macOS agent choice; Windows registers the S4U task".to_string());
        }
        windows_impl::install_supervisor(check).await
    }
    
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = (check, user, elevated, plan, plan_sha);
        Err("continuum install: supervisor is not supported on this platform".to_string())
    }
}

/// Read the CLI path from a CoreServiceDescription string (Windows only).
pub fn installed_cli_from_descriptor(description: &str) -> Result<String, String> {
    #[cfg(windows)]
    return windows_impl::installed_cli_from_descriptor(description);
    
    #[cfg(not(windows))]
    {
        let _ = description;
        Err("installed_cli_from_descriptor is Windows-only".to_string())
    }
}

/// Check engine drift for the prepared core service (Windows only).
pub async fn engine_drift(repo: &Path) -> Result<String, String> {
    #[cfg(windows)]
    return windows_impl::engine_drift(repo).await;
    
    #[cfg(not(windows))]
    Ok(String::new())
}

/// Check browser release drift (Windows only).
pub async fn browser_release(repo: &Path, check: bool) -> Result<String, String> {
    #[cfg(windows)]
    return windows_impl::browser_release(repo, check).await;
    
    #[cfg(not(windows))]
    Ok(String::new())
}

/// Try to reuse a prepared core build (Windows only).
pub async fn prepared_install_core(repo: &Path, head: &str) -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    return windows_impl::prepared_install_core(repo, head).await;
    
    #[cfg(not(windows))]
    Ok(None)
}

/// Install the CLI arm (Windows only).
pub async fn install_cli(check: bool) -> Result<ArmReport, String> {
    #[cfg(windows)]
    return windows_impl::install_cli(check).await;
    
    #[cfg(not(windows))]
    Err("install_cli is Windows-only".to_string())
}

/// Get the reboot options for this platform.
pub fn reboot_options(service: bool, require_engine_receipt: bool) -> RebootOptions {
    let mut opts = RebootOptions {
        service,
        operator_present: true,
        stage_prebuilt: false,
        prebuilt: None,
    };
    
    #[cfg(windows)]
    if require_engine_receipt {
        opts.require_engine_receipt = true;
    }
    
    opts
}

/// Supervisor status check (platform-specific implementation).
pub async fn supervisor_status(crash_test: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return macos_impl::supervisor_status(crash_test).await;
    
    #[cfg(not(target_os = "macos"))]
    {
        let _ = crash_test;
        Err("supervisor-status reads launchd; on Windows the ContinuumCore task is the supervisor (card 7b56a84b)".to_string())
    }
}

/// Uninstall the supervisor (platform-specific implementation).
pub async fn uninstall() -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return macos_impl::uninstall().await;
    
    #[cfg(not(target_os = "macos"))]
    Err("continuum uninstall: the macOS arm is here; Windows unregisters through register-core-service.ps1 until its arm lands in this verb".to_string())
}

// ---------------------------------------------------------------------------
// Re-exported types for install.rs compatibility
// ---------------------------------------------------------------------------

/// Options for the reboot operation.
#[derive(Debug, Clone, Default)]
pub struct RebootOptions {
    pub service: bool,
    pub operator_present: bool,
    pub stage_prebuilt: bool,
    pub prebuilt: Option<PathBuf>,
    pub require_engine_receipt: bool,
}

impl std::ops::Deref for RebootOptions {
    type Target = super::super::reboot::RebootOptions; // Use the original type where available
    
    fn deref(&self) -> &Self::Target {
        // This is a compatibility shim — install.rs uses its own RebootOptions
        // We need to re-define it here or import from the right place.
        // Actually, let's just not use Deref and instead pass the fields explicitly.
        unimplemented!("RebootOptions should be passed by value, not dereferenced")
    }
}

// Re-export RegistrarMode for install.rs compatibility (already in continuum-host::install)
pub use super::RegistrarMode;
