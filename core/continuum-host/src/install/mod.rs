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
