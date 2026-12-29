//! Unix adapter for elevated teardown authority.
//!
//! The platform has no consent boundary to borrow termination privilege through; the core
//! runs as another user with its own authority. All elevated requests are refused with a
//! typed error so callers can distinguish this from other failure modes.

use super::TeardownError;

pub async fn request_elevated(pid: i32, _install_dir: &str) -> Result<(), TeardownError> {
    // The real pid rides in the refusal — "pid 0" would name a process nobody asked about.
    Err(TeardownError::NoConsentBoundary(pid))
}

/// The Windows consent child's handle, NAMED here so the DECISION layer (continuum-cli-lifecycle's
/// teardown_elevated) compiles unchanged on every platform. Unix has no borrowed privilege to hold:
/// taking a capability is a refusal, and it refuses before anything is read or drained.
pub struct HeldTerminate;

impl HeldTerminate {
    pub fn take(_pid: i32) -> Result<Self, String> {
        Err(TeardownError::NotElevatedOnThisPlatform.to_string())
    }
}

impl super::HeldCapability for HeldTerminate {
    fn image(&self) -> Result<String, String> {
        Err(TeardownError::NotElevatedOnThisPlatform.to_string())
    }
    fn spend(self) -> Result<(), String> {
        Err(TeardownError::NotElevatedOnThisPlatform.to_string())
    }
}

pub fn has_teardown_authority(pid: i32) -> Result<(), TeardownError> {
    // SAFETY: signal 0 performs the permission and existence check WITHOUT delivering a signal —
    // the standard capability probe (the pre-rail graceful_stop's own branch, restored).
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        // EPERM: the process exists but belongs to another user — not our authority. Draining it and
        // then failing request_elevated would strand a drained core still answering ping: this card's
        // own failure class, so preflight must refuse here instead.
        Some(libc::EPERM) => Err(TeardownError::ProcessOpenFailed { pid, cause: err }),
        // ESRCH = already gone: nothing to tear down, so nothing to refuse.
        _ => Ok(()),
    }
}

/// There is no registered task here to name a directory from. A cross-user core with an operator
/// present reaches this refusal AFTER preflight has already said on stderr which pid was refused and
/// why; the failure direction stays safe — before any drain — and request_elevated's NoConsentBoundary
/// carries the real pid wherever elevation is actually asked for.
pub async fn installed_core_dir() -> Result<String, TeardownError> {
    Err(TeardownError::NotElevatedOnThisPlatform)
}
