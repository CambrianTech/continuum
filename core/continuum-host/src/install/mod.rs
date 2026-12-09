//! Whether the current process is running as root/elevated.
//!
//! Used by install.rs to refuse sudo installs before any supervisor work begins —
//! stopping cores or registering jobs — because a root-owned launchd job will fail
//! anyway (no gui domain for root), and Windows Task Scheduler requires admin but
//! should not be invoked from an already-elevated context without explicit consent.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix_generic;

// ---------------------------------------------------------------------------
// Public API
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
