//! Non-macOS, non-Windows Unix-like systems: no continuum supervisor arm exists here yet
//! (the LaunchDaemon and the scheduled task are the two owners this verb knows). Every arm
//! answers with its own fact or refusal — stated in this file, at compile time by being the
//! only adapter built on this platform — never with a missing function or an OS string
//! compare somewhere else (Fable, review of #6381).

use std::path::Path;

use super::{ArmError, ArmMode, ArmReport, Drift, MacosSupervisorArm, TaskReport};

/// No registered system service owns the core across a reboot on this platform: until an
/// arm is built for it, there is no handoff to state. Compile-time here, never a runtime
/// OS string compare.
pub const SERVICE_HANDOFF: bool = false;

/// Whether a published release carries this platform's engine companion, so installing it runs no engine script.
/// Stated at compile time, never an OS compare at runtime.
pub const ENGINE_IN_RELEASE: bool = false;

#[link(name = "c")]
extern "C" {
    fn geteuid() -> u32;
}

pub fn is_elevated() -> bool {
    unsafe { geteuid() == 0 }
}

// ---------------------------------------------------------------------------
// This platform's facts for arms whose subject does not exist here.
// ---------------------------------------------------------------------------

/// No scheduled task exists on this platform: the fact, not a failure — `None`, so the CLI
/// arm says so and skips rather than guessing.
pub async fn core_task_description() -> Result<Option<String>, ArmError> {
    Ok(None)
}

/// The user's PATH variable as stored; `None` is this platform's fact that it has none —
/// the CLI arm says so and skips rather than guessing.
pub async fn user_path() -> Result<Option<String>, ArmError> {
    Ok(None)
}

// ---------------------------------------------------------------------------
// Refusals, in each arm's own words: the capability exists on one OS only, and this is
// that platform's answer for it — not a missing function.
// ---------------------------------------------------------------------------

pub async fn install_supervisor_arm(
    _check_only: bool,
    _judge: impl FnOnce(&TaskReport, &TaskReport, &str) -> Result<Vec<(&'static str, Drift)>, ArmError>,
) -> Result<ArmReport, ArmError> {
    Err(ArmError::OtherPlatform { refusal: "install --supervisor: the S4U task registration is the Windows arm" })
}

pub fn register_elevated_plan(_plan_path: &Path, _plan_sha: &str) -> Result<(), ArmError> {
    Err(ArmError::OtherPlatform { refusal: "install --elevated: the scheduled-task registration is the Windows arm" })
}

pub async fn add_dir_to_user_path(_dir: &Path) -> Result<(), ArmError> {
    Err(ArmError::OtherPlatform { refusal: "the user PATH is a Windows environment concept" })
}

pub fn register_elevated_lines(_plan: &Path, _sha256: &str) -> Result<Vec<String>, ArmError> {
    Err(ArmError::OtherPlatform { refusal: "install --elevated: the launchd registration is the macOS arm" })
}

pub async fn install_supervisor_macos_arm<STOP, StopFut, UP, UpFut>(
    _arm: MacosSupervisorArm,
    _stop_core: STOP,
    _up: UP,
) -> Result<ArmReport, ArmError>
where
    STOP: FnOnce() -> StopFut,
    StopFut: std::future::Future<Output = Result<(), ArmError>>,
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    let _ = ArmMode::CheckOnly;
    Err(ArmError::OtherPlatform { refusal: "install --supervisor: the launchd agent registration is the macOS arm" })
}

pub async fn supervisor_status_arm<UP, UpFut>(_crash_test: bool, _socket: &str, _up: UP) -> Result<(), ArmError>
where
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    Err(ArmError::OtherPlatform {
        refusal: "supervisor-status reads launchd; on Windows the ContinuumCore task is the supervisor (card 7b56a84b)",
    })
}

pub fn uninstall_macos_arm() -> Result<(), ArmError> {
    Err(ArmError::OtherPlatform {
        refusal: "continuum uninstall: the macOS arm is here; Windows unregisters through register-core-service.ps1 until its arm lands in this verb",
    })
}


/// Engine drift is a Windows service fact; this platform has no such service and its answer is
/// the empty string — base's posture for every OS that is not Windows (base answered it with a
/// cfg branch at the call site; here the adapter states it by being the only one built).
pub async fn check_engine_drift(
    _repo: &Path,
    _active_engine_dir: impl FnOnce() -> Result<Option<std::path::PathBuf>, super::InstallCheckError>,
) -> Result<String, super::InstallCheckError> {
    Ok(String::new())
}

/// Browser release drift is the same Windows-service fact; same answer.
pub async fn check_browser_drift(
    _repo: &Path,
    _check: bool,
) -> Result<String, super::InstallCheckError> {
    Ok(String::new())
}


// ---------------------------------------------------------------------------
// The walk's platform facts (Fable, review of #6381 finding 2): which arms exist here, what
// --user means, and what the elevated child does are each stated by this adapter — install.rs
// names no OS. One supervisor entry carries both injections; this platform uses its own.
// ---------------------------------------------------------------------------

/// Whether this platform's CLI arm is in the binary yet: no arms at all here — the guard
/// refuses before any walk runs; the value keeps the shape honest if one ever did.
pub const CLI_ARM_PRESENT: bool = false;

/// The upfront refusal, stated by the platform that owes it (base's words, minus the runtime
/// OS interpolation this file replaces with its own knowledge).
pub fn install_guard() -> Result<(), ArmError> {
    Err(ArmError::OtherPlatform { refusal: "continuum install: this platform's arms are not in the binary yet — the Linux arm (`systemd --user` + linger) is owed; Windows and macOS are here. Until it lands: tools/scripts/install-service.sh" })
}

/// Unreachable behind the guard, but stated rather than missing.
pub fn user_choice_ok(_user: bool) -> Result<(), ArmError> { Ok(()) }

/// Unreachable behind the guard; this platform's own refusal would answer if it ever ran.
pub fn run_elevated_child(plan: &Path, sha256: &str) -> Result<(), ArmError> {
    register_elevated_plan(plan, sha256)
}

/// The supervisor arm under one name on every platform: this OS owns no supervision yet —
/// its own refusal answers (the guard normally refuses before the walk ever runs).
pub async fn install_supervisor<STOP, StopFut, UP, UpFut>(
    _check_only: bool,
    injections: super::SupervisorInjections,
    stop_core: STOP,
    up: UP,
) -> Result<ArmReport, ArmError>
where
    STOP: FnOnce() -> StopFut,
    StopFut: std::future::Future<Output = Result<(), ArmError>>,
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    let _ = injections.judge;
    install_supervisor_macos_arm(injections.macos, stop_core, up).await
}
