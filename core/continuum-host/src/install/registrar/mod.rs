//! Running airc's supervisor registrar (`register-autostart.sh` / `register-autostart.ps1`).
//!
//! The macOS arm invokes bash + register-autostart.sh; the Windows arm invokes powershell
//! with register-autostart.ps1. Both modes (Check, Repair) are handled by this adapter so
//! install.rs never contains a platform branch for registrar invocation.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Registrar mode: read-only check or repair/register.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RegistrarMode {
    /// Read only: `--check` / `-Check`. Never elevates.
    Check,
    /// Register or repair; on Windows the registrar asks for elevation only if the
    /// existing task needs it, through its own consent path.
    Repair,
}

/// Run airc's supervisor registrar from the checkout identified by `source_dir` (the directory
/// containing `.airc/install-source`). Returns `(result, captured_stdout)` — on success stdout
/// is captured so install.rs can print it for Repair mode; on failure stderr and exit status are
/// returned as an error string.
pub fn run_registrar(source_dir: &std::path::Path, airc_path: &std::path::Path, mode: RegistrarMode) -> (Result<(), String>, Option<String>) {
    os::run_registrar(source_dir, airc_path, mode)
}
