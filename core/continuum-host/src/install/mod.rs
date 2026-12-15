//! Platform-specific installer adapters for continuum-host.
//!
//! This module provides the unified interface that install.rs calls without any #[cfg]:
//! each platform's implementation lives in its own file, and mod.rs dispatches to the
//! right one via cfg. Ratchet rule: "OS differences belong inside the capability's
//! adapter within continuum-host (mod.rs holds logic once; unix.rs/windows.rs hold only
//! the differing calls), never interleaved here."

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix_generic;

// ---------------------------------------------------------------------------
// Public API — is_elevated, path_finder, registrar (existing)
// ---------------------------------------------------------------------------

/// Is the current process running as root (UID 0), or an equivalent elevated context?
pub fn is_elevated() -> bool {
    #[cfg(target_os = "macos")]
    return macos::is_elevated();

    #[cfg(windows)]
    return windows::is_elevated();

    #[cfg(not(any(target_os = "macos", windows)))]
    return unix_generic::is_elevated();
}

// ---------------------------------------------------------------------------
// Path finder (re-exported from submodule)
// ---------------------------------------------------------------------------

pub mod path_finder;
pub use path_finder::find_on_path;

// ---------------------------------------------------------------------------
// Registrar (re-exported from submodule)
// ---------------------------------------------------------------------------

pub mod registrar;
pub use registrar::{RegistrarMode, RegistrarOutcome, run_registrar};

/// Why an install-adapter call failed — typed so the caller can match on why. The words
/// live in Display, never in the type: a variant carries the fact (which read, which op),
/// not flattened text.
#[derive(Debug)]
pub enum InstallError {
    /// Reading a check's input failed while `op` ran; `op` is the static name of that read.
    Unreadable { op: &'static str },
}

impl std::fmt::Display for InstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreadable { op } => write!(f, "cannot read the install check's input while {op}"),
        }
    }
}

impl std::error::Error for InstallError {}

/// Whether the reboot path uses Windows service handoff.
pub fn is_windows_service_handoff() -> bool {
    std::env::consts::OS == "windows"
}

// ---------------------------------------------------------------------------
// Drift / prebuilt adapters — stubs on platforms where the real machinery lives
// behind core's types (host cannot import them: circular dependency). install.rs
// treats an Err as a read failure, never as measured drift.
// ---------------------------------------------------------------------------

/// Check engine drift (Windows only; empty string on other platforms).
pub async fn check_engine_drift(_repo: &std::path::Path) -> Result<String, InstallError> {
    // Stub — host cannot access PreparedCoreService (core's types). install.rs uses runtime dispatch.
    Ok(String::new())
}

/// Check browser release drift (Windows only; empty string on other platforms).
pub async fn check_browser_drift(_repo: &std::path::Path, _: bool) -> Result<String, InstallError> {
    // Stub — host cannot access PreparedCoreService (core's types). install.rs uses runtime dispatch.
    Ok(String::new())
}

/// Whether this platform has a prebuilt-core reuse path (Windows only).
pub async fn get_prebuilt_core(_repo: &std::path::Path, _head: &str) -> Result<Option<std::path::PathBuf>, InstallError> {
    // Stub — host cannot access PreparedCoreService/PrebuiltCore (core's types). install.rs uses runtime dispatch.
    Ok(None)
}