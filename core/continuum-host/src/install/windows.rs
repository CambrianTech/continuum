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

/// Run a script through Windows PowerShell 5.1 and answer with its stdout. The wait ends
/// on the process's own exit, never on a timer: `kill_on_drop` bounds a dropped future, and
/// a scheduler operation that hangs hangs visibly rather than failing at an invented deadline
/// (Fable, review of #6381 — CLAUDE.md: no timers deciding flow; `run_installer_script` below
/// is the same posture: the child must finish before its caller releases the install lease).
pub async fn powershell(script: &str) -> Result<String, String> {
    use base64::Engine;
    use std::os::windows::process::CommandExt;
    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is unset")?;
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
    let output = command.output().await.map_err(|e| format!("cannot invoke Task Scheduler: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "Task Scheduler operation failed: {}",
            plain_stderr(&String::from_utf8_lossy(&output.stderr))
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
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
    // The caller owns its wall (review item 4): a task read is thirty seconds, stated here.
    let run = tokio::time::timeout(std::time::Duration::from_secs(30), powershell(&script));
    let json = match run.await {
        Ok(inner) => inner?,
        Err(_) => return Err("Task Scheduler operation timed out".to_string()),
    };
    serde_json::from_str(&json).map_err(|e| format!("cannot read the {name} task: {e} ({json})"))
}

/// The caller's own SID, as the scheduler resolves principals.
pub async fn caller_sid() -> Result<String, String> {
    // The caller owns its wall (review item 4): the same thirty seconds a task read gets.
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        powershell("[Security.Principal.WindowsIdentity]::GetCurrent().User.Value"),
    );
    match run.await {
        Ok(inner) => inner,
        Err(_) => Err("Task Scheduler operation timed out".to_string()),
    }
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
    judge: impl FnOnce(&TaskReport, &TaskReport, &str) -> Result<Vec<(&'static str, Drift)>, String>,
) -> Result<ArmReport, ArmError> {
    let core = task_report(CORE_TASK).await.map_err(ArmError::upstream)?;
    if !core.present {
        return Err(ArmError::Failed {
            kind: ArmFailureKind::Refused,
            detail: format!(
                "continuum install --supervisor: no installed release on this machine (the {CORE_TASK} task is absent). \
                 Run the installer once — `powershell -ExecutionPolicy Bypass -File .\\install.ps1` from the checkout — \
                 which stages the release and registers it; `continuum install` converges an installed machine."
            ),
        });
    }
    let sid = caller_sid().await.map_err(ArmError::upstream)?;
    // Both tasks are read before the verdict now (the seam takes both reports): on a machine
    // with no installed release this is one extra scheduler query and the same answer.
    let deploy = task_report(DEPLOY_TASK).await.map_err(ArmError::upstream)?;
    let before = judge(&core, &deploy, &sid).map_err(ArmError::upstream)?;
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
    Err(ArmError::Failed {
        kind: ArmFailureKind::Refused,
        detail: "Supervisor provisioning drift requires the shared Windows installer; no task was re-registered and the active release was preserved".into(),
    })
}

/// The elevated child registration on Windows. The per-release Rust registrar is retired:
/// this answers with that fact rather than registering anything.
pub fn register_elevated_plan(_plan_path: &Path, _plan_sha: &str) -> Result<(), ArmError> {
    Err(ArmError::Failed {
        kind: ArmFailureKind::Refused,
        detail: "The per-release Rust registrar is retired; use the shared Windows installer to provision the protected supervisor once".into(),
    })
}

/// The installed ContinuumCore task's description under one name on every platform.
pub async fn core_task_description() -> Result<Option<String>, ArmError> {
    let report = task_report(CORE_TASK).await.map_err(ArmError::upstream)?;
    Ok(if report.present { Some(report.description) } else { None })
}

/// The user's PATH variable as stored; `None` is this platform's fact that it has none —
/// the CLI arm says so and skips rather than guessing. (Windows: always some.)
pub async fn user_path() -> Result<Option<String>, ArmError> {
    // The caller owns its wall (review item 4): an environment read is thirty seconds.
    let run = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        powershell("[Environment]::GetEnvironmentVariable('PATH','User')"),
    );
    let value = match run.await {
        Ok(inner) => inner.map_err(ArmError::upstream)?,
        Err(_) => return Err(ArmError::upstream("Task Scheduler operation timed out".to_string())),
    };
    Ok(Some(value))
}

/// Prepend a directory to the user's PATH.
pub async fn add_dir_to_user_path(dir: &Path) -> Result<(), ArmError> {
    let script = format!(
        "$d='{}'; $p=[Environment]::GetEnvironmentVariable('PATH','User'); if (-not $p) {{ $p='' }}; [Environment]::SetEnvironmentVariable('PATH', ($d + ';' + $p).TrimEnd(';'), 'User')",
        dir.display().to_string().replace('\'', "''")
    );
    // The caller owns its wall (review item 4): an environment write is thirty seconds.
    let run = tokio::time::timeout(std::time::Duration::from_secs(30), powershell(&script));
    match run.await {
        Ok(inner) => inner.map(|_| ()).map_err(ArmError::upstream),
        Err(_) => Err(ArmError::upstream("Task Scheduler operation timed out".to_string())),
    }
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