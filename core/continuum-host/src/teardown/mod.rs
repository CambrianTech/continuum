//! Platform-abstracted elevated teardown authority.
//!
//! The DECISION — which process may be ended, in what order, and what a refusal means — lives in
//! `continuum-cli-lifecycle::elevated_teardown`, where it is exercised on every machine in seconds.
//! What differs by OS is whether the privilege to terminate can be borrowed through an installer's
//! consent boundary (Windows has one; Unix does not), so the capability adapter and the escalation
//! path are platform-specific while the shared logic stays here once.
//!
//! Callers invoke a single method per operation (`request_elevated`, `execute_elevated`); cfg_attr
//! at module load time dispatches to the correct platform implementation, so no function body ever
//! contains inline #[cfg] or cfg!(windows) branches for teardown logic.

use std::path::Path;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

// ---------------------------------------------------------------------------
// Types — raw consent data returned by request_elevated for caller interpretation
// ---------------------------------------------------------------------------

/// The teardown plan carried through consent. Names the target pid and installation
/// directory so the consented child can prove it is acting on the right process.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TeardownPlan {
    /// The process to terminate after draining.
    pub pid: i32,
    /// The installation directory — used by target_is_our_core to verify the image.
    pub install_dir: String,
}

/// Raw data from an elevation attempt. The DECISION about what this means lives in the
/// caller (cli-lifecycle), not here: `elevation_outcome` interprets these into a typed
/// `TeardownError`.
pub struct RawElevationData {
    /// The consent result — Ok on success, Err with reason if refused/cancelled.
    pub consent_result: Result<String, String>,
    /// Receipt text written by the elevated child process, if any. Empty means no receipt.
    pub receipt_text: String,
}

// ---------------------------------------------------------------------------
// Typed error types — replaces stringly-typed Err("...".to_string()) returns
// so callers can distinguish without regex-matching text.
// ---------------------------------------------------------------------------

/// Errors from elevated teardown operations. Each variant maps to a specific failure mode that a
/// caller (or integration test) can distinguish without regex-matching text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TeardownError {
    /// The platform has no consent boundary to borrow termination privilege through; the core runs
    /// as another user with its own authority.
    NoConsentBoundary(i32),
    /// The --elevated flag is only meaningful on Windows (the installer's RunAs consent); Unix
    /// teardown needs no borrowed privilege and refuses elevated requests outright.
    NotElevatedOnThisPlatform,
    /// The escalation was refused by the user or timed out; the core was not touched.
    ConsentRefused(String),
    /// The target process could not be opened for termination (wrong pid, wrong privileges).
    ProcessOpenFailed(i32, String),
    /// The drain completed but the process did not exit within the bounded deadline.
    DeadlineExceeded(i32),
    /// An internal error during teardown orchestration.
    Internal(String),
}

impl std::fmt::Display for TeardownError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoConsentBoundary(pid) => write!(
                f,
                "no teardown authority over pid {pid}, and this platform has no consent boundary to borrow one through"
            ),
            Self::NotElevatedOnThisPlatform => {
                write!(f, "stop --elevated is the Windows consent child; this platform's teardown needs no borrowed privilege")
            }
            Self::ConsentRefused(reason) => write!(f, "elevation refused: {reason}"),
            Self::ProcessOpenFailed(pid, why) => write!(f, "cannot open pid {pid} for termination: {why}"),
            Self::DeadlineExceeded(pid) => {
                write!(f, "process {pid} did not exit within the teardown deadline")
            }
            Self::Internal(msg) => write!(f, "teardown internal error: {msg}"),
        }
    }
}

impl std::error::Error for TeardownError {}

/// Request elevated teardown for process `pid` running out of `install_dir`.
///
/// On Windows this escalates via PowerShell RunAs consent (the installer's boundary). Returns raw
/// consent data that the caller interprets through `elevation_outcome`. On Unix it returns
/// `NoConsentBoundary` because there is no equivalent consent mechanism — the core runs as another
/// user with its own authority.
pub async fn request_elevated<F, Fut>(
    pid: i32,
    install_dir: &str,
    run_powershell: F,
) -> Result<RawElevationData, TeardownError>
where
    F: FnOnce(&str, std::time::Duration) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    os::request_elevated(pid, install_dir, run_powershell).await
}

/// Execute the full elevated teardown sequence using a plan file and SHA-256 digest.
///
/// The plan contains the target pid and installation directory; the SHA binds the consented child
/// to exactly those bytes (a same-user process can rewrite %TEMP% but not argv of a RunAs-spawned
/// process). On Unix this returns `NotElevatedOnThisPlatform` because elevation is not needed there.
pub async fn execute_elevated<F, Fut, V>(
    plan_path: &Path,
    plan_sha: &str,
    drain: F,
    verify_target: V,
) -> Result<(), TeardownError>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = String>,
    V: FnOnce(&TeardownPlan, &str) -> Result<(), TeardownError>,
{
    os::execute_elevated(plan_path, plan_sha, drain, verify_target).await
}
