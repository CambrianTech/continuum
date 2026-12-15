//! Universal names for install arms that exist on one platform only (card 77ec829d).
//! The audited bin (`continuum install`) branches on no OS: each wrapper here carries its
//! platform difference behind its own cfg, and answers with this platform's own refusal
//! rather than a missing function. One owner per file — split out of supervisor_install.rs
//! so that file stays under the oversized-edits ceiling.

use super::{ArmReport, CORE_TASK};
#[cfg(windows)]
use super::{install_supervisor, install_supervisor_elevated, powershell, task_report};

// ---------------------------------------------------------------------------
// The arm's failure, typed: a kind a caller can match on; the words live in Display.
// ---------------------------------------------------------------------------

/// Why an arm call failed. `OtherPlatform` is this platform's static refusal (the arm exists
/// on one OS only); `Failed` names what failed (`kind`, so a caller can match) and carries the
/// diagnosis words (`detail`) — composed at the failing site, never flattened at a seam.
#[derive(Debug)]
pub enum ArmError {
    /// The arm exists on one platform only; this is that platform's own refusal, stated statically.
    OtherPlatform { refusal: &'static str },
    /// A dynamic failure: `kind` names what failed so a caller can match; `detail` carries the
    /// diagnosis words for Display and the operator.
    Failed { kind: ArmFailureKind, detail: Diagnosis },
}

/// What an arm call's [`ArmError::Failed`] was — the matchable half of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArmFailureKind {
    /// An upstream call (task report, powershell runner, launchd registration) failed with its own words.
    UpstreamCall,
    /// The job was registered but the core never came under it.
    NotSupervised,
    /// A crash-test precondition refused the test.
    CrashTestRefused,
    /// kill -9 itself failed.
    KillFailed,
    /// The core healed, but slower than the receipt allows.
    HealedTooSlow,
    /// The bounded wait for ownership ended without an owner.
    WaitOwned,
    /// The supervision verdict is not healthy (and no crash test was asked for).
    UnsupervisedVerdict,
}

/// The diagnosis words of a failed arm call — its own type, so the variant carries typed
/// text rather than any String; Display says them to the operator.
#[derive(Debug)]
pub struct Diagnosis(pub String);

impl std::fmt::Display for Diagnosis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl ArmError {
    /// Wrap an already-flattened upstream failure — a base runner's own words — as this arm's
    /// typed error. The flattening happened below this layer; wrapping it here is what keeps the
    /// seam matchable instead of adding another format site.
    pub fn upstream(why: String) -> Self {
        Self::Failed { kind: ArmFailureKind::UpstreamCall, detail: Diagnosis(why) }
    }
}

impl std::fmt::Display for ArmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherPlatform { refusal } => write!(f, "{refusal}"),
            Self::Failed { detail, .. } => write!(f, "{detail}"),
        }
    }
}

impl std::error::Error for ArmError {}

/// Wrap an upstream failure tersely at the many `?` sites below.
fn upstream(why: String) -> ArmError {
    ArmError::upstream(why)
}

// ---------------------------------------------------------------------------
// Universal names for arms that exist on one platform only. The audited bin
// (continuum install) must branch on no OS: these wrappers carry the difference,
// and answer with this platform's own refusal rather than a missing function.
// ---------------------------------------------------------------------------

/// The installed ContinuumCore task's description under one name: Windows reads the
/// task; every other platform has no such task and answers `None`.
pub async fn core_task_description() -> Result<Option<String>, ArmError> {
    #[cfg(windows)]
    {
        let report = task_report(CORE_TASK).await.map_err(upstream)?;
        return Ok(if report.present { Some(report.description) } else { None });
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// The Windows supervisor arm under one name on every platform. The base verb's old
/// `descriptor_cli` closure was never read by it (the installed CLI comes from the task's
/// release descriptor via `envelope.bootstrap`), so the dead parameter is dropped here too —
/// card 77ec829d, keeping a Result<_, String> contract out of this file.
pub async fn install_supervisor_arm(check_only: bool) -> Result<ArmReport, ArmError> {
    #[cfg(windows)]
    {
        return install_supervisor(check_only).await.map_err(upstream);
    }
    #[cfg(not(windows))]
    {
        let _ = check_only;
        Err(ArmError::OtherPlatform { refusal: "install --supervisor: the S4U task registration is the Windows arm" })
    }
}

/// The elevated child registration under one name on every platform.
pub fn register_elevated_plan(plan: &std::path::Path, plan_sha: &str) -> Result<(), ArmError> {
    #[cfg(windows)]
    {
        return install_supervisor_elevated(plan, plan_sha).map_err(upstream);
    }
    #[cfg(not(windows))]
    {
        let _ = (plan, plan_sha);
        Err(ArmError::OtherPlatform { refusal: "install --elevated: the scheduled-task registration is the Windows arm" })
    }
}

/// The user's PATH variable as stored, on the platform whose environment has one;
/// `None` elsewhere — the CLI arm says so and skips rather than guessing.
pub async fn user_path() -> Result<Option<String>, ArmError> {
    #[cfg(windows)]
    {
        let value = powershell(
            "[Environment]::GetEnvironmentVariable('PATH','User')",
            std::time::Duration::from_secs(30),
        )
        .await
        .map_err(upstream)?;
        return Ok(Some(value));
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// Prepend a directory to the user's PATH, on the platform whose environment has one.
pub async fn add_dir_to_user_path(dir: &std::path::Path) -> Result<(), ArmError> {
    #[cfg(windows)]
    {
        let script = format!(
            "$d='{}'; $p=[Environment]::GetEnvironmentVariable('PATH','User'); if (-not $p) {{ $p='' }}; [Environment]::SetEnvironmentVariable('PATH', ($d + ';' + $p).TrimEnd(';'), 'User')",
            dir.display().to_string().replace('\'', "''")
        );
        return powershell(&script, std::time::Duration::from_secs(30)).await.map(|_| ()).map_err(upstream);
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        Err(ArmError::OtherPlatform { refusal: "the user PATH is a Windows environment concept" })
    }
}

/// The macOS elevated registration's lines under one name on every platform.
pub fn register_elevated_lines(plan: &std::path::Path, sha256: &str) -> Result<Vec<String>, ArmError> {
    #[cfg(target_os = "macos")]
    {
        return crate::launchd::live::register_elevated(plan, sha256).map_err(upstream);
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (plan, sha256);
        Err(ArmError::OtherPlatform { refusal: "install --elevated: the launchd registration is the macOS arm" })
    }
}

/// What the macOS supervisor arm does about drift it reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ArmMode {
    /// Read the registered supervision against the contract and report; write nothing.
    CheckOnly,
    /// Report, then on drift write: stop through the save rail, register, hand over the launch.
    Converge,
}

/// Which launchd domain the registration targets.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SupervisorDomain {
    /// The system LaunchDaemon (the default; one sudo).
    System,
    /// The user's agent (`--user`).
    UserAgent,
}

/// Everything the macOS supervisor arm needs, grouped so the call site says what travels
/// together. The bin injects its own pieces (socket, home, slot path, artifact/command/
/// library-path computations); every other platform answers with this arm's refusal.
pub struct MacosSupervisorArm {
    pub mode: ArmMode,
    pub domain: SupervisorDomain,
    pub socket: String,
    pub home: String,
    pub slot: std::path::PathBuf,
    /// Resolves the core artifact to register (the bin's own computation).
    pub resolve_artifact: fn() -> Result<std::path::PathBuf, ArmError>,
    /// Builds the direct-launch Command for an artifact.
    pub command_of: fn(&std::path::Path, &str) -> std::process::Command,
    /// Applies the runtime library path to a launch Command.
    pub library_path_on: fn(&mut std::process::Command) -> Result<(), ArmError>,
}

/// The macOS supervisor arm of `continuum install` under one name on every platform.
/// The body reads the registered supervision against the contract and, on drift — unless
/// `mode` is [`ArmMode::CheckOnly`] — writes: stop any core on the socket through the save
/// rail, register with the binary as the command (system LaunchDaemon by default;
/// [`SupervisorDomain::UserAgent`] = the agent), hand it the launch, and refuse a core
/// launchd does not own.
pub async fn install_supervisor_macos_arm<STOP, STOP_FUT, UP, UP_FUT>(
    arm: MacosSupervisorArm,
    stop_core: STOP,
    up: UP,
) -> Result<ArmReport, ArmError>
where
    STOP: FnOnce() -> STOP_FUT,
    STOP_FUT: std::future::Future<Output = Result<(), ArmError>>,
    UP: Fn() -> UP_FUT,
    UP_FUT: std::future::Future<Output = bool>,
{
    #[cfg(target_os = "macos")]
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
            let job = live::job().map_err(upstream)?;
            let plist = match &job {
                Some(j) => {
                    let path = j.domain.plist_path(std::path::Path::new(&home));
                    let text = std::fs::read_to_string(&path).map_err(|e| ArmError::Failed {
                        kind: ArmFailureKind::UpstreamCall,
                        detail: Diagnosis(format!("cannot read {}: {e}", path.display())),
                    })?;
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
            let owned = live::job().map_err(upstream)?.and_then(|j| live::job_pid(&j.domain)) == Some(pid);
            println!(
                "▶ a core (pid {pid}) is serving {socket}{} — stopping it through the save rail before re-registering",
                if owned { " under the existing launchd job" } else { " outside launchd" }
            );
            let _ = stop_core().await?;
        }
        // live::install takes the Domain by value while read() borrows it afterwards: one
        // clone, bound outside the call so what travels is visible at the binding.
        let registration_domain = want.clone();
        let job = live::install(registration_domain, &artifact, &slot, &socket, &env).map_err(upstream)?;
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
            live::kickstart(&job.domain).map_err(upstream)?;
        }
        let core_pid = || live::serving_core_pid(&socket);
        match live::wait_owned(&job, runs_before, core_pid, up, Duration::from_secs(5 * 60)).await {
            Ok(pid) => println!("✓ {} owns the core (pid {pid}); `continuum supervisor-status --crash-test` proves the heal", job.domain.target()),
            Err(why) => {
                let on_demand = live::domain_on_demand_only_recently(Duration::from_secs(3 * 60));
                let detail = Diagnosis(format!(
                    "registered but NOT supervised: {why}{}",
                    if on_demand {
                        " — launchd: \"pending spawn, domain in on-demand-only mode\": the user agent cannot run on this Mac; run `continuum install` (system, sudo once)"
                    } else {
                        ""
                    }
                ));
                return Err(ArmError::Failed { kind: ArmFailureKind::NotSupervised, detail });
            }
        }
        let after = read()?;
        for d in &after {
            println!("  supervisor: still {d:?}");
        }
        return Ok(ArmReport { drift_before: before.len(), drift_after: after.len() });
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (arm.mode, arm.domain, stop_core, up);
        Err(ArmError::OtherPlatform { refusal: "install --supervisor: the launchd agent registration is the macOS arm" })
    }
}

/// `continuum supervisor-status [--crash-test]` under one name on every platform: reads the
/// launchd job, its pid, the core's pid and what launchd's log said about the domain, and
/// prints ONE of the verdicts. Exit 0 only for SUPERVISED. The crash test is the receipt
/// itself — kill -9 the core and time the relaunch, refusing success unless the core that
/// answers is the job's own pid; refused when no job is registered (killing an unsupervised
/// core is not a test, it is an outage).
pub async fn supervisor_status_arm<UP, UP_FUT>(crash_test: bool, socket: &str, up: UP) -> Result<(), ArmError>
where
    UP: Fn() -> UP_FUT,
    UP_FUT: std::future::Future<Output = bool>,
{
    #[cfg(target_os = "macos")]
    {
        use crate::launchd::{live, supervision_verdict};
        use std::time::Duration;
        let core_pid = || live::serving_core_pid(socket);
        let job = live::job().map_err(upstream)?;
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
                Err(ArmError::Failed { kind: ArmFailureKind::UnsupervisedVerdict, detail: Diagnosis(verdict.line()) })
            };
        }
        let Some(job) = job else {
            return Err(ArmError::Failed {
                kind: ArmFailureKind::CrashTestRefused,
                detail: Diagnosis("--crash-test refused: no launchd job is registered — killing an unsupervised core is an outage, not a test".to_string()),
            });
        };
        let Some(victim) = core_pid() else {
            return Err(ArmError::Failed {
                kind: ArmFailureKind::CrashTestRefused,
                detail: Diagnosis("--crash-test refused: no core is answering to crash".to_string()),
            });
        };
        if job_pid != Some(victim) {
            let detail = Diagnosis(format!(
                "--crash-test refused: launchd's pid {job_pid:?} is not the core {victim}; the core is an orphan and would not come back"
            ));
            return Err(ArmError::Failed { kind: ArmFailureKind::CrashTestRefused, detail });
        }
        eprintln!("▶ crash test: kill -9 {victim}; waiting for {} to relaunch it", job.domain.target());
        let runs_before = live::spawn_runs(&job.domain);
        // SAFETY: a plain signal to a pid this process just read as the supervised core.
        let rc = unsafe { libc::kill(victim as i32, libc::SIGKILL) };
        if rc != 0 {
            let detail = Diagnosis(format!("kill -9 {victim} failed: {}", std::io::Error::last_os_error()));
            return Err(ArmError::Failed { kind: ArmFailureKind::KillFailed, detail });
        }
        let t0 = std::time::Instant::now();
        let fresh = move || core_pid().filter(|p| *p != victim);
        match live::wait_owned(&job, runs_before, fresh, up, Duration::from_secs(120)).await {
            Ok(pid) => {
                let secs = t0.elapsed().as_secs();
                eprintln!("✅ healed: {} relaunched the core (pid {pid}) in {secs}s", job.domain.target());
                println!("{}", serde_json::json!({ "crash_test": "healed", "seconds": secs, "pid": pid }));
                if secs > 60 {
                    let detail = Diagnosis(format!("healed, but in {secs}s — the receipt is 60 s"));
                    return Err(ArmError::Failed { kind: ArmFailureKind::HealedTooSlow, detail });
                }
                Ok(())
            }
            Err(why) => {
                let again = live::domain_on_demand_only_recently(Duration::from_secs(5 * 60));
                let detail = Diagnosis(format!(
                    "NOT HEALED after {}s: {why}{}",
                    t0.elapsed().as_secs(),
                    if again { " — launchd: \"pending spawn, domain in on-demand-only mode\"; install the system LaunchDaemon" } else { "" }
                ));
                Err(ArmError::Failed { kind: ArmFailureKind::WaitOwned, detail })
            }
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (crash_test, socket, up);
        Err(ArmError::OtherPlatform {
            refusal: "supervisor-status reads launchd; on Windows the ContinuumCore task is the supervisor (card 7b56a84b)",
        })
    }
}

/// `continuum uninstall` under one name on every platform: unregister the job from launchd
/// (both domains). The staged binary and `~/.continuum` stay; a running core is stopped by
/// the bootout. Every other platform answers with this verb's own note.
pub fn uninstall_macos_arm() -> Result<(), ArmError> {
    #[cfg(target_os = "macos")]
    {
        let removed = crate::launchd::live::uninstall().map_err(upstream)?;
        if removed.is_empty() {
            println!("no launchd job registered for {}", crate::launchd::LABEL);
        }
        for domain in removed {
            println!("✓ removed {}", domain.target());
        }
        return Ok(());
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(ArmError::OtherPlatform {
            refusal: "continuum uninstall: the macOS arm is here; Windows unregisters through register-core-service.ps1 until its arm lands in this verb",
        })
    }
}