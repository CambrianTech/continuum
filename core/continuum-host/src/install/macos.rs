//! macOS: the launchd supervisor boundary and this platform's install arms. The machinery
//! itself is `continuum_host::launchd` (moved here with the arms, card 77ec829d); this file
//! holds only what differs — the registration flow over that machinery, and this platform's
//! facts and refusals for the arms that belong to another OS.

use std::path::Path;

use super::{
    ArmError, ArmFailureKind, ArmMode, ArmReport, Drift, MacosSupervisorArm, SupervisorDomain,
    TaskReport,
};

/// A reboot does NOT hand this machine's core to a registered system service in the
/// Windows sense: launchd ownership is expressed by the supervisor arms themselves, and
/// the reboot handoff waits on the job (`launchd::live::wait_owned`) rather than on a
/// service handoff. Stated here, at compile time — never an OS string compare at runtime
/// (Fable, review of #6381).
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
// The macOS arms, under their universal names. Bodies moved verbatim from the
// deleted universal_arms.rs (card 77ec829d); `crate::launchd` is this crate's own
// module now, so every path reads the same.
// ---------------------------------------------------------------------------

/// The macOS elevated registration's lines: what the consented sudo run writes.
pub fn register_elevated_lines(plan: &Path, sha256: &str) -> Result<Vec<String>, ArmError> {
    crate::launchd::live::register_elevated(plan, sha256).map_err(|why| ArmError::upstream(&why))
}

/// The macOS supervisor arm of `continuum install`. The body reads the registered
/// supervision against the contract and, on drift — unless [`ArmMode::CheckOnly`] — writes:
/// stop any core on the socket through the save rail, register with the binary as the
/// command (system LaunchDaemon by default; [`SupervisorDomain::UserAgent`] = the agent),
/// hand it the launch, and refuse a core launchd does not own.
pub async fn install_supervisor_macos_arm<STOP, StopFut, UP, UpFut>(
    arm: MacosSupervisorArm,
    stop_core: STOP,
    up: UP,
) -> Result<ArmReport, ArmError>
where
    STOP: FnOnce() -> StopFut,
    StopFut: std::future::Future<Output = Result<(), ArmError>>,
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    use crate::launchd::{live, mac_drift, Domain, MacDrift};
    use std::time::Duration;
    let MacosSupervisorArm { mode, domain, socket, home, slot, resolve_artifact, command_of, library_path_on } = arm;
    let want = match domain {
        SupervisorDomain::UserAgent => {
            // SAFETY: getuid has no preconditions and cannot fail.
            Domain::Gui(unsafe { libc::getuid() })
        }
        SupervisorDomain::System => Domain::System,
    };
    let read = || -> Result<Vec<MacDrift>, ArmError> {
        let job = live::job().map_err(|why| ArmError::upstream(&why))?;
        let plist = match &job {
            Some(j) => {
                let path = j.domain.plist_path(std::path::Path::new(&home));
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| ArmError::reported(ArmFailureKind::UpstreamCall, &format!("cannot read {}: {e}", path.display())))?;
                Some(text)
            }
            None => None,
        };
        let job_pid = job.as_ref().and_then(|j| live::job_pid(&j.domain));
        let on_demand = live::domain_on_demand_only_recently(Duration::from_secs(15 * 60));
        Ok(mac_drift(
            job.as_ref().zip(plist.as_deref()).map(|(j, p)| (&j.domain, p)),
            &want,
            job_pid,
            live::serving_core_pid(&socket),
            on_demand,
        ))
    };
    let before = read()?;
    if before.is_empty() {
        println!("✓ supervisor: converged — {} owns the core, binary as the command, lanes survive a kickstart", want.target());
        return Ok(ArmReport::converged());
    }
    for d in &before {
        println!("  supervisor: {d:?}");
    }
    if mode == ArmMode::CheckOnly {
        println!("✗ supervisor: drifted; `continuum install` registers {} and hands it the launch", want.target());
        return Ok(ArmReport::read_only(before.len()));
    }

    let artifact = (resolve_artifact)()?;
    // What launchd must carry for the exec to find its libraries: ORT and the runtime
    // library dirs, read off a Command so it is the direct launch's computation. NOT
    // config.env — the core applies that file to itself on every boot
    // (`config_env::apply_to_process`); frozen into the plist it would outlive an edit
    // until the next `install` (Fable, #4228 review).
    let mut probe = (command_of)(&artifact, &socket);
    (library_path_on)(&mut probe)?;
    let mut env: Vec<(String, String)> = probe
        .get_envs()
        .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
        .collect();
    // launchd's PATH is the system's; the core finds airc and the engines on the
    // operator's. Captured at install, visible in the plist, no login shell needed.
    if let Ok(path) = std::env::var("PATH") {
        env.push(("PATH".to_string(), path));
    }
    // Whatever core holds the socket — an orphan, or the previous registration's own pid
    // — goes down through the save rail before the job is booted out, which would end it
    // without one. Like `reboot`, an unsaved module is printed, not fatal: the goal is a
    // supervised core, and refusing would leave the node down.
    if let Some(pid) = live::serving_core_pid(&socket) {
        let owned = live::job().map_err(|why| ArmError::upstream(&why))?.and_then(|j| live::job_pid(&j.domain)) == Some(pid);
        println!(
            "▶ a core (pid {pid}) is serving {socket}{} — stopping it through the save rail before re-registering",
            if owned { " under the existing launchd job" } else { " outside launchd" }
        );
        let _ = stop_core().await?;
    }
    // live::install takes the Domain by value while read() borrows it afterwards: one
    // clone, bound outside the call so what travels is visible at the binding.
    let registration_domain = want.clone();
    let job = live::install(registration_domain, &artifact, &slot, &socket, &env).map_err(|why| ArmError::upstream(&why))?;
    // The caller's artifact is the installed slot when one exists (its resolver prefers
    // it), so this REGISTERS what is in the slot; the core arm (or `reboot`) is what
    // brings HEAD to the slot.
    if artifact.canonicalize().ok() == job.slot.canonicalize().ok() {
        println!("  artifact: the slot's own binary (the core arm brings HEAD to the slot)");
    } else {
        println!("  artifact: staged {} into the slot", artifact.display());
    }
    println!("✓ registered {} → {} {socket}", job.domain.target(), job.slot.display());
    // The system daemon was started by its bootstrap (RunAtLoad) inside the elevated half
    // — a kickstart there needs root and is not owed. The agent is kickstarted: on a gui
    // domain in on-demand-only mode bootstrap does NOT start it (measured).
    let runs_before = live::spawn_runs(&job.domain);
    if matches!(job.domain, Domain::Gui(_)) {
        live::kickstart(&job.domain).map_err(|why| ArmError::upstream(&why))?;
    }
    let core_pid = || live::serving_core_pid(&socket);
    match live::wait_owned(&job, runs_before, core_pid, up, Duration::from_secs(5 * 60)).await {
        Ok(pid) => println!("✓ {} owns the core (pid {pid}); `continuum supervisor-status --crash-test` proves the heal", job.domain.target()),
        Err(why) => {
            let on_demand = live::domain_on_demand_only_recently(Duration::from_secs(3 * 60));
            return Err(ArmError::reported(
                ArmFailureKind::NotSupervised,
                &format!(
                    "registered but NOT supervised: {why}{}",
                    if on_demand {
                        " — launchd: \"pending spawn, domain in on-demand-only mode\": the user agent cannot run on this Mac; run `continuum install` (system, sudo once)"
                    } else {
                        ""
                    }
                ),
            ));
        }
    }
    let after = read()?;
    for d in &after {
        println!("  supervisor: still {d:?}");
    }
    Ok(ArmReport { drift_before: before.len(), drift_after: after.len() })
}

/// `continuum supervisor-status [--crash-test]`: reads the launchd job, its pid, the core's
/// pid and what launchd's log said about the domain, and prints ONE of the verdicts. Exit 0
/// only for SUPERVISED. The crash test is the receipt itself — kill -9 the core and time the
/// relaunch, refusing success unless the core that answers is the job's own pid; refused when
/// no job is registered (killing an unsupervised core is not a test, it is an outage).
pub async fn supervisor_status_arm<UP, UpFut>(crash_test: bool, socket: &str, up: UP) -> Result<(), ArmError>
where
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    use crate::launchd::{live, supervision_verdict};
    use std::time::Duration;
    let core_pid = || live::serving_core_pid(socket);
    let job = live::job().map_err(|why| ArmError::upstream(&why))?;
    let job_pid = job.as_ref().and_then(|j| live::job_pid(&j.domain));
    let on_demand = live::domain_on_demand_only_recently(Duration::from_secs(15 * 60));
    let verdict: crate::launchd::SupervisionVerdict = supervision_verdict(job.as_ref().map(|j| j.domain.clone()), job_pid, core_pid(), on_demand);
    eprintln!("{}", verdict.line());
    println!(
        "{}",
        serde_json::json!({
            "domain": job.as_ref().map(|j| j.domain.target()),
            "slot": job.as_ref().map(|j| j.slot.display().to_string()),
            "job_pid": job_pid,
            "core_pid": core_pid(),
            "domain_on_demand_only_last_15m": on_demand,
            "verdict": format!("{verdict:?}"),
            "healthy": verdict.is_healthy(),
        })
    );
    if !crash_test {
        return if verdict.is_healthy() {
            Ok(())
        } else {
            Err(ArmError::reported(ArmFailureKind::UnsupervisedVerdict, &verdict.line()))
        };
    }
    let Some(job) = job else {
        return Err(ArmError::reported(
            ArmFailureKind::CrashTestRefused,
            &"--crash-test refused: no launchd job is registered — killing an unsupervised core is an outage, not a test".to_string(),
        ));
    };
    let Some(victim) = core_pid() else {
        return Err(ArmError::reported(
            ArmFailureKind::CrashTestRefused,
            &"--crash-test refused: no core is answering to crash".to_string(),
        ));
    };
    if job_pid != Some(victim) {
        return Err(ArmError::reported(
            ArmFailureKind::CrashTestRefused,
            &format!(
                "--crash-test refused: launchd's pid {job_pid:?} is not the core {victim}; the core is an orphan and would not come back"
            ),
        ));
    }
    eprintln!("▶ crash test: kill -9 {victim}; waiting for {} to relaunch it", job.domain.target());
    let runs_before = live::spawn_runs(&job.domain);
    // SAFETY: a plain signal to a pid this process just read as the supervised core.
    let rc = unsafe { libc::kill(victim as i32, libc::SIGKILL) };
    if rc != 0 {
        return Err(ArmError::reported(
            ArmFailureKind::KillFailed,
            &format!("kill -9 {victim} failed: {}", std::io::Error::last_os_error()),
        ));
    }
    let t0 = std::time::Instant::now();
    let fresh = move || core_pid().filter(|p| *p != victim);
    match live::wait_owned(&job, runs_before, fresh, up, Duration::from_secs(120)).await {
        Ok(pid) => {
            let secs = t0.elapsed().as_secs();
            eprintln!("✅ healed: {} relaunched the core (pid {pid}) in {secs}s", job.domain.target());
            println!("{}", serde_json::json!({ "crash_test": "healed", "seconds": secs, "pid": pid }));
            if secs > 60 {
                return Err(ArmError::reported(
                    ArmFailureKind::HealedTooSlow,
                    &format!("healed, but in {secs}s — the receipt is 60 s"),
                ));
            }
            Ok(())
        }
        Err(why) => {
            let again = live::domain_on_demand_only_recently(Duration::from_secs(5 * 60));
            Err(ArmError::reported(
                ArmFailureKind::WaitOwned,
                &format!(
                    "NOT HEALED after {}s: {why}{}",
                    t0.elapsed().as_secs(),
                    if again { " — launchd: \"pending spawn, domain in on-demand-only mode\"; install the system LaunchDaemon" } else { "" }
                ),
            ))
        }
    }
}

/// `continuum uninstall`: unregister the job from launchd (both domains). The staged binary
/// and `~/.continuum` stay; a running core is stopped by the bootout.
pub fn uninstall_macos_arm() -> Result<(), ArmError> {
    let removed = crate::launchd::live::uninstall().map_err(|why| ArmError::upstream(&why))?;
    if removed.is_empty() {
        println!("no launchd job registered for {}", crate::launchd::LABEL);
    }
    for domain in removed {
        println!("✓ removed {}", domain.target());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// This platform's facts and refusals for arms that belong to another OS.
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

/// Whether this platform's CLI arm (PATH copies following the slot's CLI) is in the binary yet.
/// macOS: owed — the slot carries no CLI descriptor on this OS yet; the walk says so and never
/// counts it as converged.
pub const CLI_ARM_PRESENT: bool = false;

/// This platform has its arms in the binary (the upfront refusal belongs to platforms that do
/// not — unix_generic states its own).
pub fn install_guard() -> Result<(), ArmError> { Ok(()) }

/// --user selects the launchd domain on this OS (agent vs system): always accepted here.
pub fn user_choice_ok(_user: bool) -> Result<(), ArmError> { Ok(()) }

/// The elevated child on macOS: prints the registration's lines and returns — base's flow,
/// under one name.
pub fn run_elevated_child(plan: &Path, sha256: &str) -> Result<(), ArmError> {
    for line in register_elevated_lines(plan, sha256)? {
        println!("{line}");
    }
    Ok(())
}

/// The supervisor arm under one name on every platform: this OS's launchd registration over
/// the injected pieces; check_only is already encoded in the arm's mode.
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
    install_supervisor_macos_arm(injections.macos, stop_core, up).await
}
