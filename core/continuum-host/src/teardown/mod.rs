//! Platform-abstracted elevated teardown authority.
//!
//! The DECISION — which process may be ended, in what order, and what a refusal means — lives in
//! `continuum-cli-lifecycle::elevated_teardown`, where it is exercised on every machine in seconds.
//! What differs by OS is whether the privilege to terminate can be borrowed through an installer's
//! consent boundary (Windows has one; Unix does not), so all platform-specific logic lives in this
//! module and nowhere else — no other file in the tree contains cfg_attr or #[cfg] for teardown.

use std::path::{Path, PathBuf};

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The capability type every platform names the same: Windows holds a real TERMINATE handle across
/// the drain; Unix refuses at take (there is no borrowed privilege there to hold). Re-exported so
/// the DECISION layer (continuum-cli-lifecycle::elevated_teardown) runs one sequence on both.
pub use os::HeldTerminate;

// ---------------------------------------------------------------------------
// Typed error types
// ---------------------------------------------------------------------------

/// Errors from elevated teardown operations. Each variant maps to a specific failure mode that a
/// caller (or integration test) can distinguish without regex-matching text.
#[derive(Debug)]
pub enum TeardownError {
    /// The platform has no consent boundary to borrow termination privilege through; the core runs
    /// as another user with its own authority.
    NoConsentBoundary(i32),
    /// The --elevated flag is only meaningful on Windows (the installer's RunAs consent); Unix
    /// teardown needs no borrowed privilege and refuses elevated requests outright.
    NotElevatedOnThisPlatform,
    /// The escalation was refused or failed at the consent boundary: the pid plus what the attempt
    /// reported. No words ride in the variant — Display carries them, and a child's raw output was
    /// printed where it failed (the install/mod.rs ArmError posture).
    ConsentRefused(i32, ConsentOutcome),
    /// The target process could not be opened for termination (wrong pid, wrong privileges); the
    /// OS cause travels typed.
    ProcessOpenFailed { pid: i32, cause: std::io::Error },
    /// Even elevated, OpenProcess(TERMINATE) failed: the privilege this escalation exists to borrow
    /// is not held by the consented token either (measured on the Windows node, 2026-09-22). The pid
    /// and OS cause travel typed; Display carries the words.
    PrivilegeNotHeld { pid: i32, cause: std::io::Error },
    /// The drain completed but the process did not exit within the bounded deadline.
    DeadlineExceeded(i32),
    /// A named stage failed with an OS cause; Display names both. Stages whose diagnosis is text
    /// (a plan's own words, a hash mismatch) print at their site — nothing is dropped silently.
    StageFailed { stage: &'static str, cause: std::io::Error },
    /// A teardown input file could not be read; the path and OS cause travel typed so the words stay
    /// beside the type (the ArmError posture), never formatted at the site.
    PlanUnreadable { path: std::path::PathBuf, cause: std::io::Error },
    /// The teardown plan on disk does not match its registered SHA-256; refusing to terminate
    /// anything. The hashes were printed where the mismatch was found.
    PlanDigestMismatch,
}

/// What a powershell consent attempt reported — classified ONCE at the seam that saw its output,
/// facts only. `DeclinedByUser` is the common case and says nothing was touched; the raw words of
/// any other outcome were printed where they failed, so the channel never needs to carry them.
#[derive(Debug)]
pub enum ConsentOutcome {
    /// The user declined RunAs (or the system refused): the pid is untouched and still serving.
    DeclinedByUser(u32),
    /// Powershell ran and exited non-zero for another reason; the exit code is the fact.
    ExitedNonZero(u32),
    /// Powershell could not be run at all (missing shell, no SystemRoot); the OS cause travels typed.
    SpawnFailed(std::io::Error),
    /// The consent prompt never answered within its deadline.
    TimedOut,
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
            Self::ConsentRefused(pid, outcome) => match outcome {
                ConsentOutcome::DeclinedByUser(_) => write!(
                    f,
                    "pid {pid} is untouched and still serving. Nothing was drained, nothing was terminated"
                ),
                ConsentOutcome::ExitedNonZero(code) => write!(
                    f,
                    "the elevated teardown did not complete for pid {pid}; powershell exited with code {code} — its words were reported where it failed"
                ),
                ConsentOutcome::SpawnFailed(cause) => write!(
                    f,
                    "powershell could not be run to ask consent for pid {pid}: {cause}"
                ),
                ConsentOutcome::TimedOut => write!(
                    f,
                    "the consent prompt for pid {pid} never answered; nothing was drained"
                ),
            },
            Self::ProcessOpenFailed { pid, cause } => write!(f, "cannot open pid {pid} for termination: {cause}"),
            Self::PrivilegeNotHeld { pid, cause } => write!(
                f,
                "even elevated, OpenProcess(pid {pid}, TERMINATE) failed: {cause} — the privilege this escalation exists to borrow is not held by the consented token either. Nothing was drained"
            ),
            Self::DeadlineExceeded(pid) => {
                write!(f, "process {pid} did not exit within the teardown deadline")
            }
            Self::StageFailed { stage, cause } => write!(f, "teardown stage failed ({stage}): {cause}"),
            Self::PlanUnreadable { path, cause } => write!(f, "cannot read the teardown plan {}: {cause}", path.display()),
            Self::PlanDigestMismatch => write!(
                f,
                "the teardown plan on disk does not match its registered SHA-256; refusing to terminate anything"
            ),
        }
    }
}

impl std::error::Error for TeardownError {}

// ---------------------------------------------------------------------------
// The capability contract and the receipt convention — pure, shared by both adapters.
// ---------------------------------------------------------------------------

/// A teardown capability that has been TAKEN and is being HELD.
///
/// The sequence in continuum-cli-lifecycle::elevated_teardown is written against this trait rather
/// than against the Windows handle, so the ORDER — take, observe through what was taken, drain,
/// spend — is provable on any machine (a test with a fake capability records that the drain ran
/// after the handle was taken and before it was spent; a Windows-only sequence could only ever have
/// been asserted in a comment from here). Defined HERE because the OS adapters implement it and this
/// crate sits under continuum-cli-lifecycle, never above it.
pub trait HeldCapability: Sized {
    /// The image the HELD process is running. Read through the capability, never by a
    /// second lookup on the pid.
    fn image(&self) -> Result<String, String>;
    /// Spend it. Consumes self: a capability is used once.
    fn spend(self) -> Result<(), String>;
}

/// The receipt the elevated child leaves beside the plan. ONE convention for both sides of the
/// consent boundary: the parent (request_elevated) reads and removes THIS, never the child's
/// stdout — an elevated child's stdout is a window that closes.
pub fn receipt_path(plan: &Path) -> PathBuf {
    plan.with_extension("receipt.txt")
}

// ---------------------------------------------------------------------------
// Public API — all platform-specific logic is inside this module; callers pass no OS-shaped args.
// ---------------------------------------------------------------------------

/// Request elevated teardown for process `pid` running out of `install_dir`.
///
/// On Windows: escalates via PowerShell RunAs consent (the installer's boundary). The powershell
/// runner lives here in windows.rs so stop.rs never references a platform-specific function.
/// On Unix: returns `NoConsentBoundary` because the platform has no equivalent consent mechanism —
/// the core runs as another user with its own authority.
pub async fn request_elevated(
    pid: i32,
    install_dir: &str,
) -> Result<(), TeardownError> {
    os::request_elevated(pid, install_dir).await
}

/// Is the current user able to terminate `pid`? Probed BEFORE any drain. Reports only what the OS answered.
/// On Windows: opens a query handle and closes it immediately; Err when the process exists but cannot be
/// opened (a stale pidfile answering ERROR_INVALID_PARAMETER means no authority, not refusal).
/// On Unix: signal 0 — Ok when we can signal it or it is already gone; Err(EPERM) when the core runs as
/// another user, which must never pass preflight and then strand a drained core.
pub fn has_teardown_authority(pid: i32) -> Result<(), TeardownError> {
    os::has_teardown_authority(pid)
}

/// The one rendering of these typed failures into the String channel stop.rs already speaks: rendered
/// once, here beside the type — the install/mod.rs posture. Inside this crate the error stays matchable;
/// a caller on the String channel takes it with a bare `?`.
impl From<TeardownError> for String {
    fn from(e: TeardownError) -> String { e.to_string() }
}

/// What installation directory the supervisor registered for this core? On Windows, reads from Task Scheduler; on Unix returns an error because there is no installer consent boundary.
pub async fn installed_core_dir() -> Result<String, TeardownError> {
    os::installed_core_dir().await
}

// ---------------------------------------------------------------------------
// Pure function: interpret elevation outcome (portable across platforms).
/// Called by cli-lifecycle tests with mock consent input. On Windows the real call chain is:
/// host/teardown → os adapter (powershell) → ConsentOutcome → elevation_outcome(). The child's own
/// account (the receipt file) is diagnostic and printed where the failure happens; the error carries
/// only matchable facts — never a bare String (the install/mod.rs ArmError posture).
pub fn elevation_outcome(
    pid: i32,
    consent: Result<String, ConsentOutcome>,
    receipt_text: &str,
) -> Result<(), TeardownError> {
    let Err(outcome) = consent else { return Ok(()) };

    if !matches!(outcome, ConsentOutcome::DeclinedByUser(_)) && !receipt_text.trim().is_empty() {
        // The child's receipt is its own account of what ran before the refusal — printed beside the
        // error so the operator sees both; it never rides inside a typed variant.
        eprintln!("teardown: elevated child receipt for pid {pid}: {}", receipt_text.trim());
    }

    Err(TeardownError::ConsentRefused(pid as i32, outcome))
}


// ---------------------------------------------------------------------------
// Plan type — shared between platform adapters so they accept the same data shape.
// The decision logic (which process to end, in what order) lives in elevated_teardown;
// this struct is just the data contract between that layer and the OS adapter.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeardownPlan {
    pub pid: i32,
    /// The directory the installed core lives in, from the `ContinuumCore` descriptor.
    pub install_dir: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_contains_expected_substrings() {
        let err = TeardownError::NoConsentBoundary(42);
        assert!(err.to_string().contains("no teardown authority"));

        let err = TeardownError::NotElevatedOnThisPlatform;
        assert!(err.to_string().contains("--elevated"));
    }
}
