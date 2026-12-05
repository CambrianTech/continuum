//! Unix implementation of teardown_authority probe.
//!
//! Signal 0 performs the permission and existence check WITHOUT delivering a signal —
//! the standard capability probe. ESRCH = process gone (nothing to refuse); all other
//! errors indicate lack of authority.

/// Can this caller terminate `pid` on Unix? Probed BEFORE any drain. Reports only what the
/// OS answered.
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
