//! Windows: the Task Scheduler boundary and this platform's install arms. Only the calls
//! that differ live here — the arm contracts, the report vocabulary and the drift verdict's
//! types are held once in `super` (mod.rs), and the judgment half of task registration is
//! injected by its caller from continuum-cli-lifecycle, which owns the installed-release
//! record this platform's tasks describe.

use std::path::{Path, PathBuf};

use super::{
    plain_stderr, ArmError, ArmFailureKind, ArmMode, ArmReport, CORE_TASK, DEPLOY_EVERY_MIN,
    DEPLOY_TASK, Drift, MacosSupervisorArm, TaskReport,
};

/// A reboot hands this machine's core to a registered system service: the ContinuumCore
/// scheduled task (S4U at boot). Stated here, at compile time — never an OS string compare
/// at runtime (Fable, review of #6381).
pub const SERVICE_HANDOFF: bool = true;

/// Whether a published release carries this platform's engine companion, so installing it runs no engine script.
/// Stated at compile time, never an OS compare at runtime.
pub const ENGINE_IN_RELEASE: bool = true;

#[link(name = "shell32")]
extern "C" {
    fn IsUserAnAdmin() -> i32;
}

pub fn is_elevated() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

// ---------------------------------------------------------------------------
// The scheduler boundary: the only code here that talks to Task Scheduler, and it does
// so through one PowerShell seam. Moved from continuum-cli-lifecycle's supervisor_install
// (card 77ec829d) — pre-existing calls keep their words; what changed is the wait.
// ---------------------------------------------------------------------------

/// Run a script through Windows PowerShell 5.1 and answer with its stdout. The caller states
/// its own wall and the runner applies it once (card 77ec829d review item 4, Fable): a probe's
/// thirty seconds and an install's ten minutes are different facts. `kill_on_drop` still bounds
/// a dropped future; on expiry the child is killed and the wait ends with the timeout's word.
/// What the runner could not do, as facts rather than prose. Each caller renders these into its own
/// words: install's below keeps today's verbatim for its existing callers; the teardown adapter
/// classifies them into ConsentOutcome at the seam that saw the output (card db28fd39 review).
#[derive(Debug)]
pub enum PowershellFailure {
    /// SystemRoot is unset — the shell's own directory cannot be named.
    NoSystemRoot,
    /// The child could not be spawned at all; the OS cause travels typed.
    SpawnFailed(std::io::Error),
    /// The stated wall passed before the child exited (kill_on_drop has killed it by now).
    TimedOut,
    /// Ran and exited non-zero: the exit code and its stderr are the facts.
    ExitedNonZero { code: u32, stderr: String },
}

/// The seam's own words for its own failure, beside the type (the ArmError posture): install's
/// wrapper renders these verbatim for its existing callers; teardown classifies the facts and never
/// needs the prose.
impl std::fmt::Display for PowershellFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSystemRoot => write!(f, "SystemRoot is unset"),
            Self::SpawnFailed(cause) => write!(f, "cannot invoke Task Scheduler: {cause}"),
            Self::TimedOut => write!(f, "Task Scheduler operation timed out"),
            Self::ExitedNonZero { stderr, .. } => write!(f, "Task Scheduler operation failed: {}", plain_stderr(stderr)),
        }
    }
}

/// Run a script through Windows PowerShell 5.1 and answer with its stdout, or WHY it could not run.
pub async fn powershell_checked(script: &str, limit: std::time::Duration) -> Result<String, PowershellFailure> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").ok_or(PowershellFailure::NoSystemRoot)?;
    let shell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes); // -EncodedCommand is UTF-16LE base64 at this process boundary
    let mut command = std::process::Command::new(shell);
    command
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        // Windows PowerShell 5.1 builds its own module path when this is unset. Inherited from
        // a pwsh 7 caller it leads with 7's module folders, 5.1 cannot load 7's
        // Microsoft.PowerShell.Utility, and Get-FileHash is "not recognized" (the 5090 install,
        // 2026-09-28, card 1b040de5).
        .env_remove("PSModulePath")
        .stdin(std::process::Stdio::null())
        .creation_flags(0x0800_0000);
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    // The caller states its own wall and the runner applies it once (card 77ec829d review):
    // a probe's thirty seconds and an install's ten minutes are different facts.
    let output = match tokio::time::timeout(limit, command.output()).await {
        Ok(Ok(output)) => output,
        Ok(Err(e)) => return Err(PowershellFailure::SpawnFailed(e)),
        Err(_) => return Err(PowershellFailure::TimedOut),
    };
    if !output.status.success() {
        return Err(PowershellFailure::ExitedNonZero {
            // unwrap_or: no exit code means the child was killed or never started; 1 is powershell's
            // generic failure and the stderr carried above is the truth.
            code: output.status.code().unwrap_or(1) as u32,
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Today's words for today's callers: the runner's facts rendered exactly as they were before the
/// typed failure existed (card db28fd39 review — a second consumer of the seam classifies, install
/// keeps its prose).
pub async fn powershell(script: &str, limit: std::time::Duration) -> Result<String, String> {
    match powershell_checked(script, limit).await {
        Ok(stdout) => Ok(stdout),
        // The words live once, in the failure's Display — every arm rendered them verbatim before.
        Err(failure) => Err(failure.to_string()),
    }
}

/// Run a foreground install operation, keeping build progress on stdout and
/// returning PowerShell's stderr with a failure. A hidden child's inherited
/// console handles do not reliably show its errors to the operator.
/// Unlike scheduler reads, registration/builds have no probe timeout: the child
/// must finish before its caller releases the install lease.
pub fn run_installer_script(shell: &std::path::Path, script: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let output = Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        // Preserve native Windows PowerShell module discovery across pwsh callers.
        .env_remove("PSModulePath")
        .creation_flags(0x0800_0000)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("installer operation could not start: {e}"))?;
    let diagnostic = plain_stderr(&String::from_utf8_lossy(&output.stderr));
    if !output.status.success() {
        let detail = if diagnostic.is_empty() {
            "PowerShell returned no stderr; inspect the installer progress output"
        } else {
            &diagnostic
        };
        return Err(format!(
            "installer operation failed ({}): {detail}",
            output.status
        ));
    }
    // Successful native commands may still have warnings; do not swallow them.
    if !diagnostic.is_empty() {
        eprintln!("{diagnostic}");
    }
    Ok(())
}

/// Task XML as `schtasks /Create /XML` reads it: UTF-16LE with a BOM, matching the
/// document's own `encoding="UTF-16"` declaration.
pub fn write_task_xml(path: &Path, xml: &str) -> Result<(), String> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(xml.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(path, bytes).map_err(|e| format!("install: cannot write {}: {e}", path.display()))
}

/// One task as the scheduler reports it, through one query — enough to judge drift from
/// the contract. The report shape lives in `super`; this is the read that fills it.
pub async fn task_report(name: &str) -> Result<TaskReport, String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); \
         $n='{name}'; $t=Get-ScheduledTask | Where-Object {{ $_.TaskName -eq $n -and $_.TaskPath -eq '\\' }}; \
         if ($null -eq $t) {{ '{{\"present\":false}}'; exit 0 }}; \
         $s=New-Object -ComObject 'Schedule.Service'; $s.Connect(); $sd=[string]$s.GetFolder('\\').GetTask($n).GetSecurityDescriptor(4); \
         $u=[string]$t.Principal.UserId; $sid=''; \
         try {{ if ($u -match '^S-1-') {{ $sid=$u }} else {{ $sid=(New-Object System.Security.Principal.NTAccount($u)).Translate([System.Security.Principal.SecurityIdentifier]).Value }} }} catch {{ $sid='' }}; \
         $a=@($t.Actions); \
         [pscustomobject]@{{present=$true; description=[string]$t.Description; command=$(if ($a.Count -ge 1) {{ [string]$a[0].Execute }} else {{ '' }}); \
         arguments=$(if ($a.Count -ge 1) {{ [string]$a[0].Arguments }} else {{ '' }}); workingDirectory=$(if ($a.Count -ge 1) {{ [string]$a[0].WorkingDirectory }} else {{ '' }}); enabled=[bool]$t.Settings.Enabled; state=[string]$t.State; \
         logonType=[string]$t.Principal.LogonType; runLevel=[string]$t.Principal.RunLevel; userSid=$sid; \
         triggers=[string[]]@($t.Triggers | ForEach-Object {{ $_.CimClass.CimClassName }}); actions=$a.Count; sddl=$sd}} | ConvertTo-Json -Compress"
    );
    // A task read states its own wall: thirty seconds (card 77ec829d review item 4).
    let json = powershell(&script, std::time::Duration::from_secs(30)).await?;
    serde_json::from_str(&json).map_err(|e| format!("cannot read the {name} task: {e} ({json})"))
}

/// The caller's own SID, as the scheduler resolves principals.
pub async fn caller_sid() -> Result<String, String> {
    // The caller states its own wall: the same thirty seconds a task read gets.
    powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value", std::time::Duration::from_secs(30)).await
}

// ---------------------------------------------------------------------------
// The arms, under their universal names.
// ---------------------------------------------------------------------------

/// `continuum install --supervisor` on Windows: read both tasks through the boundary above
/// and hand them to `judge` — the injected verdict from continuum-cli-lifecycle, which owns
/// the installed-release record the task descriptions ARE (this crate depends on nothing in
/// Continuum, so the judgment comes to the caller's data, not the other way round). Prints
/// and reports; convergence itself belongs to the shared installer now.
pub async fn install_supervisor_arm(
    check_only: bool,
    judge: impl FnOnce(&TaskReport, &TaskReport, &str) -> Result<Vec<(&'static str, Drift)>, ArmError>,
) -> Result<ArmReport, ArmError> {
    let core = task_report(CORE_TASK).await.map_err(|why| ArmError::upstream(&why))?;
    if !core.present {
        return Err(ArmError::reported(
            ArmFailureKind::Refused,
            &format!(
                "continuum install --supervisor: no installed release on this machine (the {CORE_TASK} task is absent). \
                 Run the installer once — `powershell -ExecutionPolicy Bypass -File .\\install.ps1` from the checkout — \
                 which stages the release and registers it; `continuum install` converges an installed machine."
            ),
        ));
    }
    let sid = caller_sid().await.map_err(|why| ArmError::upstream(&why))?;
    // Both tasks are read before the verdict now (the seam takes both reports): on a machine
    // with no installed release this is one extra scheduler query and the same answer.
    let deploy = task_report(DEPLOY_TASK).await.map_err(|why| ArmError::upstream(&why))?;
    let before = judge(&core, &deploy, &sid)?;
    if before.is_empty() {
        println!(
            "✓ supervisor: converged — {CORE_TASK} S4U at boot (state {}), {DEPLOY_TASK} S4U every {DEPLOY_EVERY_MIN} min (state {})",
            core.state, deploy.state
        );
        return Ok(ArmReport::converged());
    }
    for (task, d) in &before {
        println!("  supervisor: {task}: {d:?}");
    }
    if check_only {
        println!(
            "✗ supervisor: drifted from the contract in {} way(s); `continuum install` converges it (one elevation)",
            before.len()
        );
        return Ok(ArmReport::read_only(before.len()));
    }
    Err(ArmError::reported(
        ArmFailureKind::Refused,
        "Supervisor provisioning drift requires the shared Windows installer; no task was re-registered and the active release was preserved".into(),
    ))
}

/// The elevated child registration on Windows. The per-release Rust registrar is retired:
/// this answers with that fact rather than registering anything.
pub fn register_elevated_plan(_plan_path: &Path, _plan_sha: &str) -> Result<(), ArmError> {
    Err(ArmError::reported(
        ArmFailureKind::Refused,
        "The per-release Rust registrar is retired; use the shared Windows installer to provision the protected supervisor once".into(),
    ))
}

/// The installed ContinuumCore task's description under one name on every platform.
pub async fn core_task_description() -> Result<Option<String>, ArmError> {
    let report = task_report(CORE_TASK).await.map_err(|why| ArmError::upstream(&why))?;
    Ok(if report.present { Some(report.description) } else { None })
}

/// The user's PATH variable as stored; `None` is this platform's fact that it has none —
/// the CLI arm says so and skips rather than guessing. (Windows: always some.)
pub async fn user_path() -> Result<Option<String>, ArmError> {
    // An environment read states its own wall: thirty seconds.
    let value = powershell("[Environment]::GetEnvironmentVariable('PATH','User')", std::time::Duration::from_secs(30)).await.map_err(|why| ArmError::upstream(&why))?;
    Ok(Some(value))
}

/// Prepend a directory to the user's PATH.
pub async fn add_dir_to_user_path(dir: &Path) -> Result<(), ArmError> {
    let script = format!(
        "$d='{}'; $p=[Environment]::GetEnvironmentVariable('PATH','User'); if (-not $p) {{ $p='' }}; [Environment]::SetEnvironmentVariable('PATH', ($d + ';' + $p).TrimEnd(';'), 'User')",
        dir.display().to_string().replace('\'', "''")
    );
    // An environment write states its own wall: thirty seconds.
    powershell(&script, std::time::Duration::from_secs(30)).await.map(|_| ()).map_err(|why| ArmError::upstream(&why))
}

// The macOS arms' refusals, in this platform's own words: the arm exists on one OS only.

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

// ---------------------------------------------------------------------------
// The install's drift checks (card 77ec829d review item 3, second round): the real Windows
// measurement under the universal names mod.rs re-exports. Base semantics preserved exactly —
// the slot `current` names when it holds a stamped engine, else the one the release registered;
// the repo's own scripts do the measuring. A check that cannot run prints its words HERE, at
// the failure, and answers InstallCheckError for the channel: no variant carries a bare String,
// and nothing is silently "no drift".
// ---------------------------------------------------------------------------

/// Print an upstream failure where it happens and answer the typed fact for the channel.
fn report_check_failure(op: &str, why: String) -> super::InstallCheckError {
    eprintln!("install: {op} check could not run: {why}");
    if op == "browser release" {
        super::InstallCheckError::Browser
    } else {
        super::InstallCheckError::Engine
    }
}

/// Engine drift against the installed service. `active_engine_dir` is the bin's one fact this
/// crate cannot reach (the engine slot `current` names); everything else lives here, with base's
/// own script and a probe's thirty-second wall.
pub async fn check_engine_drift(
    repo: &Path,
    active_engine_dir: impl FnOnce() -> Result<Option<PathBuf>, super::InstallCheckError>,
) -> Result<String, super::InstallCheckError> {
    // The bin's fact already carries its typed error — its words were printed where the read failed.
    let current = active_engine_dir()?;
    let directory = match current {
        Some(dir) => dir.to_string_lossy().replace('\'', "''"),
        None => {
            // The slot `current` names nothing: the engine the release registered — its
            // description is JSON this crate reads. Base's fallback, in base's words.
            let report = task_report(CORE_TASK)
                .await
                .map_err(|why| report_check_failure("engine drift", why))?;
            if !report.present {
                return Err(report_check_failure(
                    "engine drift",
                    "ContinuumCore is not registered".to_string(),
                ));
            }
            /// The one field of an installed release's description this crate reads, decoded once
            /// at the seam (string_identities' advice): never a field read by name from a Value.
            #[derive(serde::Deserialize)]
            struct ReleaseEngine { engine: String }
            let paths: ReleaseEngine = serde_json::from_str(&report.description)
                .map_err(|e| report_check_failure("engine drift", e.to_string()))?;
            match Path::new(&paths.engine).parent() {
                Some(p) => p.to_string_lossy().replace('\'', "''"),
                None => {
                    return Err(report_check_failure(
                        "engine drift",
                        "installed engine has no directory".to_string(),
                    ))
                }
            }
        }
    };
    let repo = repo.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ErrorActionPreference='Stop'; . '{repo}/tools/scripts/lib/windows-service.ps1'; . '{repo}/tools/scripts/lib/win-modules.ps1'; Get-CoreEngineDrift -Directory '{}' -Requirement (Get-CoreEngineRequirement -RepoRoot '{repo}')",
        directory
    );
    powershell(&script, std::time::Duration::from_secs(30))
        .await
        .map_err(|why| report_check_failure("engine drift", why))
}

/// Browser release drift — base's own script; `check` chooses measuring from updating, and the
/// update is the foreground install operation it always was (the child finishes before its
/// caller releases the install lease).
pub async fn check_browser_drift(
    repo: &Path,
    check: bool,
) -> Result<String, super::InstallCheckError> {
    let repo = repo.to_string_lossy().replace('\'', "''");
    let action = if check { "Get-CoreBrowserReleaseDrift" } else { "Update-CoreBrowserRelease" };
    let script = format!(
        "$ErrorActionPreference='Stop'; . '{repo}/tools/scripts/lib/install-common.ps1'; . '{repo}/tools/scripts/lib/windows-service.ps1'; . '{repo}/tools/scripts/lib/win-modules.ps1'; {action} -RepoRoot '{repo}'"
    );
    if check {
        powershell(&script, std::time::Duration::from_secs(30))
            .await
            .map_err(|why| report_check_failure("browser release", why))
    } else {
        let root = std::env::var_os("SystemRoot").ok_or_else(|| report_check_failure("browser release", "SystemRoot is unset".to_string()))?;
        let shell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        run_installer_script(&shell, &script)
            .map_err(|why| report_check_failure("browser release", why))
            .map(|_| String::new())
    }
}


// ---------------------------------------------------------------------------
// The walk's platform facts (Fable, review of #6381 finding 2): which arms exist here, what
// --user means, and what the elevated child does are each stated by this adapter — install.rs
// names no OS. One supervisor entry carries both injections; this platform uses its own.
// ---------------------------------------------------------------------------

/// Whether this platform's CLI arm is in the binary yet: yes — the slot carries its CLI and
/// the user PATH exists here.
pub const CLI_ARM_PRESENT: bool = true;

/// This platform has its arms in the binary (the upfront refusal belongs to platforms that do
/// not — unix_generic states its own).
pub fn install_guard() -> Result<(), ArmError> { Ok(()) }

/// --user is the macOS agent choice; Windows registers the S4U task — base's own words.
pub fn user_choice_ok(user: bool) -> Result<(), ArmError> {
    if user {
        Err(ArmError::OtherPlatform { refusal: "--user is the macOS agent choice; Windows registers the S4U task" })
    } else {
        Ok(())
    }
}

/// The elevated child on Windows: the per-release Rust registrar is retired — base's fact,
/// stated by this adapter (the shared installer provisions the protected supervisor once).
pub fn run_elevated_child(plan: &Path, sha256: &str) -> Result<(), ArmError> {
    register_elevated_plan(plan, sha256)
}

/// The supervisor arm under one name on every platform: this OS's S4U task registration over
/// the injected judgment; the launchd pieces and the save-rail closures are not this OS's.
pub async fn install_supervisor<STOP, StopFut, UP, UpFut>(
    check_only: bool,
    injections: super::SupervisorInjections,
    _stop_core: STOP,
    _up: UP,
) -> Result<ArmReport, ArmError>
where
    // the save-rail closures are not this OS's, but their types must still be nameable: with no bound the
    // caller's `StopFut` and `UpFut` cannot be inferred and the Windows binary does not compile
    STOP: FnOnce() -> StopFut,
    StopFut: std::future::Future<Output = Result<(), ArmError>>,
    UP: Fn() -> UpFut,
    UpFut: std::future::Future<Output = bool>,
{
    install_supervisor_arm(check_only, injections.judge).await
}
