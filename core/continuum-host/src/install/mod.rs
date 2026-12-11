//! Platform-specific installer adapters for continuum-host.
//!
//! This module provides a unified interface that install.rs calls without any #[cfg].
//! Each platform's implementation lives in its own file; mod.rs dispatches via cfg
//! to the correct one. The ratchet rule: "An OS difference belongs in its capability's
//! adapter in continuum-host (mod.rs holds the logic once, unix.rs/windows.rs only the
//! calls that differ), never interleaved here."

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix_generic;

// ---------------------------------------------------------------------------
// Public API — is_elevated, path_finder, registrar (existing)
// ---------------------------------------------------------------------------

/// Is the current process running as root (UID 0) or equivalent elevated context?
pub fn is_elevated() -> bool {
    #[cfg(target_os = "macos")]
    return macos::is_elevated();
    
    #[cfg(windows)]
    return windows::is_elevated();
    
    #[cfg(not(any(target_os = "macos", windows)))]
    return unix_generic::is_elevated();
}

// ---------------------------------------------------------------------------
// Path finder (re-exported from sub-module)
// ---------------------------------------------------------------------------

pub mod path_finder;
pub use path_finder::find_on_path;

// ---------------------------------------------------------------------------
// Registrar (re-exported from sub-module)
// ---------------------------------------------------------------------------

pub mod registrar;
pub use registrar::{RegistrarMode, run_registrar};

// ---------------------------------------------------------------------------
// Supervisor dispatcher — install.rs delegates OS branching to these functions.
// Each platform's cfg dispatch lives here; install.rs never sees a #[cfg].
// ---------------------------------------------------------------------------

/// An arm of the supervisor installer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum InstallArm {
    Supervisor,
    Core,
    Airc,
    Cli,
}

impl InstallArm {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Supervisor => "supervisor",
            Self::Core => "core",
            Self::Airc => "airc",
            Self::Cli => "cli",
        }
    }

    pub const ALL: [Self; 4] = [
        Self::Supervisor, Self::Core, Self::Airc, Self::Cli,
    ];
}

/// Report from running an arm.
#[derive(Clone)]
pub struct ArmReport {
    pub drift_before: usize,
    pub drift_after: usize,
}

impl ArmReport {
    pub fn converged() -> Self {
        Self { drift_before: 0, drift_after: 0 }
    }

    pub fn read_only(drifts: usize) -> Self {
        Self { drift_before: drifts, drift_after: drifts }
    }
}

/// A result from running an arm: Ok(report) or Err(message).
pub type ArmResult = Result<ArmReport, String>;

/// Supervisor operation error.
#[derive(Debug)]
pub enum SupervisorError {
    /// Platform-specific message.
    Message(String),
    /// An individual arm failed with its reason.
    ArmFailed(InstallArm, String),
}

impl std::fmt::Display for SupervisorError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Message(msg) => write!(f, "{msg}"),
            Self::ArmFailed(arm, why) => write!(f, "{} arm failed: {why}", arm.name()),
        }
    }
}

impl std::error::Error for SupervisorError {}

/// Check whether the given options want to run this specific arm.
pub fn options_runs_arm(options: &InstallOptions, arm: InstallArm) -> bool {
    match (options.runs_supervisor, options.runs_core, options.runs_airc, options.runs_cli, arm) {
        (true, _, _, _, InstallArm::Supervisor) | (_, true, _, _, InstallArm::Core)
        | (_, _, true, _, InstallArm::Airc) | (_, _, _, true, InstallArm::Cli) => true,
        _ => false,
    }
}

/// Options passed to the supervisor installer.
pub struct InstallOptions {
    pub elevated: bool,
    pub plan: Option<String>,
    pub plan_sha: Option<String>,
    pub check: bool,
    pub user: bool,  // macOS agent vs system domain (ignored on Windows)
    pub runs_supervisor: bool,
    pub runs_core: bool,
    pub runs_airc: bool,
    pub runs_cli: bool,
}

/// Dispatch the main install path for this platform.
/// Note: install.rs handles its own runtime dispatch via std::env::consts::OS directly,
/// because host cannot import core types (circular dependency). Host provides only
/// utility adapters (path_finder, registrar) and Windows-specific helpers that use cfg internally.
pub async fn run_install(options: InstallOptions) -> Result<(), String> {
    // Not used — install.rs does its own runtime dispatch. Kept for future expansion.
    let _ = options;
    Err("run_install: not implemented; see install.rs for runtime dispatch".to_string())
}

/// The orchestrator's verdict, one for every platform: drift summed across the arms
/// that ran, exit non-zero only on what remains; twice = "nothing changed".
pub fn finish_install(
    check: bool,
    reports: &[(InstallArm, ArmReport)],
    failed: &[(InstallArm, String)],
) -> Result<(), String> {
    // An arm that could not run is one remaining drift with its reason (#4236) — the
    // verb's exit is the sum over every arm, never the first error.
    let remaining: usize = reports.iter().map(|(_, r)| r.drift_after).sum::<usize>() + failed.len();
    let found: usize = reports.iter().map(|(_, r)| r.drift_before).sum::<usize>() + failed.len();
    let ran = reports.len() + failed.len();
    if remaining > 0 {
        let could_not = if failed.is_empty() {
            String::new()
        } else {
            format!(
                " ({} arm(s) could not run: {})",
                failed.len(),
                failed.iter().map(|(a, _)| a.name()).collect::<Vec<_>>().join(", ")
            )
        };
        return if check {
            Err(format!("install --check: {remaining} way(s) drifted across {ran} arm(s){could_not}; `continuum install` converges them"))
        } else {
            Err(format!("install: {remaining} way(s) still drifted after running {ran} arm(s){could_not} — read the lines above"))
        };
    }
    println!(
        "✓ install: {ran} arm(s) converged{}",
        if found == 0 { " — nothing changed" } else { "" }
    );
    Ok(())
}

/// The installed CLI, read out of the ContinuumCore task's description (the release
/// descriptor) — the slot's single source.
pub fn installed_cli_from_windows_descriptor(_description: &str) -> Result<String, String> {
    Err("installed_cli_from_descriptor is Windows-only; use runtime dispatch in install.rs".to_string())
}

/// Check engine drift (Windows only; returns empty string on other platforms).
pub async fn check_engine_drift(_repo: &std::path::Path) -> Result<String, String> {
    // Stub — host cannot access PreparedCoreService (core types). install.rs uses runtime dispatch.
    Ok(String::new())
}

/// Check browser release drift (Windows only; returns empty string on other platforms).
pub async fn check_browser_drift(_repo: &std::path::Path, _: bool) -> Result<String, String> {
    // Stub — host cannot access PreparedCoreService (core types). install.rs uses runtime dispatch.
    Ok(String::new())
}

/// Whether the reboot path uses Windows service handoff.
pub fn is_windows_service_handoff() -> bool {
    std::env::consts::OS == "windows"
}

/// Whether this platform has a prebuilt-core reuse path (Windows only).
pub async fn get_prebuilt_core(_repo: &std::path::Path, _head: &str) -> Result<Option<std::path::PathBuf>, String> {
    // Stub — host cannot access PreparedCoreService/PrebuiltCore (core types). install.rs uses runtime dispatch.
    Ok(None)
}
