//! Unix implementation of teardown authority probe.
//!
//! Uses kill(pid, 0) to check if we can signal the process — this is the standard
//! capability probe on POSIX systems.

use std::path::Path;

/// Can this caller terminate `pid`? Probed BEFORE any drain. Reports only what the OS answered.
pub(super) fn teardown_authority(pid: i32) -> Result<(), String> {
    // SAFETY: signal 0 performs the permission and existence check WITHOUT delivering
    // a signal — the standard capability probe.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EPERM) => Err(format!("signal 0 to pid {pid} refused: {err}")),
        // ESRCH = already gone: nothing to tear down, so nothing to refuse.
        _ => Ok(()),
    }
}

/// The directory the core runs from — on Unix this is not tracked by a service registry.
/// Returns an error indicating that elevated teardown is not needed on this platform.
pub(super) async fn installed_core_dir() -> Result<String, String> {
    Err("elevation is not available on this platform; use sudo or the installer to gain privilege".to_string())
}
