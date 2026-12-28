//! `continuum install --supervisor`: converge this machine's OS supervisor to the
//! contract, from the binary, the same way every time.
//!
//! Joel, 2026-09-18: *"What's the repeatable process or inside an install? … Are all
//! concerns wired into the same location? Same strategy. Do NOT hand jack."* and
//! *"it needs to be in our own binary here."* The contract (card 7b56a84b, audit
//! §5 D): **the core is a service, not a session child** — supervised by the OS,
//! run whether or not anyone is logged on, unprivileged. On Windows that is a
//! Scheduled Task with an S4U principal (no stored password, no interactive
//! session to die with) and a boot trigger, plus its sibling `ContinuumDeploy`
//! (the deploy consumer, every ten minutes, same principal). Until 2026-09-19 the
//! core ran `Interactive` + AtLogOn and the 5090 went dark for 2 h 42 m when the
//! logon session tore down.
//!
//! What this verb does NOT do: build, stage, or pick the release. The installed
//! release is the one the `ContinuumCore` task already names — its description IS
//! the descriptor (`CoreServiceDescription`), the single source of the slot. This
//! verb re-registers that same release under the contract's principal and
//! trigger, registers the consumer beside it, grants the caller read/execute on
//! both, and verifies by re-reading the scheduler — never by its own exit code.
//!
//! Elevation: registering an S4U task needs an administrator token. The
//! unelevated verb writes a typed plan, asks Windows for ONE consent
//! (`Start-Process -Verb RunAs` on this same binary with `--elevated --plan`),
//! and the elevated child does only the registration. The core and every build
//! stay unelevated.
//!
//! The pure halves — the task XML the scheduler is handed, the drift verdict, the
//! caller-access read of an SDDL — are platform-independent and pinned by tests.
//! macOS (a LaunchDaemon, Fable's arm) and Linux (`systemd --user` + linger,
//! Cormac's arm) plug into the same verb; until they land the verb says which
//! owner, never "unsupported".

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub mod maintenance;
pub mod consumer_rollout;

// The scheduler boundary and the arm contracts live in continuum-host now (card 77ec829d,
// Fable's review of #6381): this module keeps the pure judgment half — plan, spec, drift
// verdict — over those types. Re-exported here so every existing path (the maintenance
// tree, tests, bin plumbing) keeps one spelling; the arms themselves are called from
// continuum_host::install directly, with no cfg at the call site.
pub use continuum_host::install::{
    ArmError, ArmFailureKind, ArmMode, ArmReport, CORE_TASK, DEPLOY_EVERY_MIN, DEPLOY_TASK, Drift, MacosSupervisorArm,
    SupervisorDomain, TaskReport, plain_stderr,
};
#[cfg(windows)]
pub use continuum_host::install::{caller_sid, powershell, run_installer_script, task_report};

/// A deploy tick may build: 50 min on the 5090, 70 on IntelMac. Four hours is the
/// wall past which the tick is a hang, not a build.
const DEPLOY_TIME_LIMIT: &str = "PT4H";

/// The registration plan: what the elevated child registers, and nothing else.
/// Same shape the installer's PowerShell registrar takes (`register-core-service.ps1`),
/// so a plan is a plan whichever registrar reads it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SupervisorPlan {
    /// The core task's command (the hidden-launcher shell).
    pub shell: String,
    /// The core task's arguments (the launcher's `-File … -CorePath …` line).
    pub arguments: String,
    /// The release descriptor JSON — the task's description, the slot's single source.
    pub description: String,
    /// The caller's SID: the principal both tasks run as, and the grantee of read/execute.
    pub user_sid: String,
    /// The installed CLI the deploy consumer runs.
    pub cli: String,
}

/// When a task fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trigger {
    /// At system startup — the supervisor's trigger: no logon needed.
    Boot,
    /// Every `minutes`, from `start` (ISO 8601 local, no zone), indefinitely.
    Every { minutes: u32, start: String },
}

/// One scheduled task as the contract states it. Rendered to Task Scheduler XML
/// (`schtasks /Create /XML`), which is the one representation that carries an S4U
/// principal, a boot trigger and restart-on-failure declaratively.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskSpec {
    pub name: &'static str,
    pub description: String,
    pub user_sid: String,
    pub trigger: Trigger,
    pub command: String,
    pub arguments: String,
    /// ISO 8601 duration; `PT0S` = unlimited (the supervisor never times out).
    pub execution_time_limit: &'static str,
    /// `(interval, count)`: relaunch the action when it exits non-zero.
    pub restart_on_failure: Option<(&'static str, u32)>,
}

impl TaskSpec {
    /// The supervisor: the installer's launcher line, S4U at boot, relaunched a
    /// minute after any exit, forever.
    pub fn core(plan: &SupervisorPlan) -> Self {
        let installed = crate::installed_release::envelope(&plan.description);
        Self {
            name: CORE_TASK,
            description: plan.description.clone(),
            user_sid: plan.user_sid.clone(),
            trigger: Trigger::Boot,
            command: match &installed {
                Ok(Some(e)) => e.bootstrap.clone(),
                Ok(None) => plan.shell.clone(),
                Err(_) => String::new(),
            },
            arguments: match installed {
                Ok(Some(e)) => e.arguments("core"),
                Ok(None) => plan.arguments.clone(),
                Err(_) => String::new(),
            },
            execution_time_limit: "PT0S",
            restart_on_failure: Some(("PT1M", 999)),
        }
    }

    /// The deploy consumer: the installed CLI, S4U, every ten minutes from `start`.
    pub fn deploy(plan: &SupervisorPlan, start: String) -> Self {
        // Only validated plans reach the production drift observer. Malformed
        // envelopes remain invalid actions instead of becoming legacy execution.
        let installed = crate::installed_release::envelope(&plan.description);
        Self {
            name: DEPLOY_TASK,
            description: "Continuum deploy consumer: turns a DeployRequest from the Rust tracker into reboot --service. Registered by `continuum install`; session-independent.".to_string(),
            user_sid: plan.user_sid.clone(),
            trigger: Trigger::Every { minutes: DEPLOY_EVERY_MIN, start },
            command: match &installed { Ok(Some(e)) => e.bootstrap.clone(), Ok(None) => plan.cli.clone(), Err(_) => String::new() },
            arguments: match installed { Ok(Some(e)) => e.arguments("deploy"), Ok(None) => "deploy-consume".to_string(), Err(_) => String::new() },
            execution_time_limit: DEPLOY_TIME_LIMIT,
            restart_on_failure: None,
        }
    }

    /// The Task Scheduler 1.4 document for this spec. Values are XML-escaped; the
    /// principal is the SID (the scheduler resolves and displays the name).
    pub fn to_xml(&self) -> String {
        let trigger = match &self.trigger {
            Trigger::Boot => "<BootTrigger><Enabled>true</Enabled></BootTrigger>".to_string(),
            Trigger::Every { minutes, start } => format!(
                "<TimeTrigger><StartBoundary>{}</StartBoundary><Enabled>true</Enabled>\
                 <Repetition><Interval>PT{minutes}M</Interval><StopAtDurationEnd>false</StopAtDurationEnd></Repetition></TimeTrigger>",
                xml_escape(start)
            ),
        };
        let restart = match self.restart_on_failure {
            Some((interval, count)) => {
                format!("<RestartOnFailure><Interval>{interval}</Interval><Count>{count}</Count></RestartOnFailure>")
            }
            None => String::new(),
        };
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\
             <Task version=\"1.4\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\
             <RegistrationInfo><Description>{desc}</Description></RegistrationInfo>\
             <Triggers>{trigger}</Triggers>\
             <Principals><Principal id=\"Author\"><UserId>{sid}</UserId><LogonType>S4U</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>\
             <Settings>\
             <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\
             <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\
             <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\
             <AllowHardTerminate>true</AllowHardTerminate>\
             <StartWhenAvailable>true</StartWhenAvailable>\
             <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\
             <AllowStartOnDemand>true</AllowStartOnDemand>\
             <Enabled>true</Enabled>\
             <Hidden>false</Hidden>\
             <RunOnlyIfIdle>false</RunOnlyIfIdle>\
             <WakeToRun>false</WakeToRun>\
             <ExecutionTimeLimit>{limit}</ExecutionTimeLimit>\
             {restart}\
             <Priority>7</Priority>\
             </Settings>\
             <Actions Context=\"Author\"><Exec><Command>{cmd}</Command><Arguments>{args}</Arguments></Exec></Actions>\
             </Task>",
            desc = xml_escape(&self.description),
            sid = xml_escape(&self.user_sid),
            limit = self.execution_time_limit,
            cmd = xml_escape(&self.command),
            args = xml_escape(&self.arguments),
        )
    }
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The drift of both tasks from what `plan` would register. Pure; the elevated
/// step runs only when this is non-empty, and the verify after it demands empty.
pub fn drift(
    core: &TaskReport,
    deploy: &TaskReport,
    plan: &SupervisorPlan,
) -> Vec<(&'static str, Drift)> {
    let mut out = Vec::new();
    let core_spec = TaskSpec::core(plan);
    for d in drift_of(core, &core_spec, "MSFT_TaskBootTrigger") {
        out.push((CORE_TASK, d));
    }
    let deploy_spec = TaskSpec::deploy(plan, String::new());
    for d in drift_of(deploy, &deploy_spec, "MSFT_TaskTimeTrigger") {
        out.push((DEPLOY_TASK, d));
    }
    out
}

fn drift_of(report: &TaskReport, spec: &TaskSpec, trigger_class: &str) -> Vec<Drift> {
    if !report.present {
        return vec![Drift::Absent];
    }
    let mut out = Vec::new();
    if report.logon_type != "S4U" {
        out.push(Drift::LogonType(report.logon_type.clone()));
    }
    if report.run_level != "Limited" {
        out.push(Drift::RunLevel(report.run_level.clone()));
    }
    if report.triggers.len() != 1 || report.triggers[0] != trigger_class {
        out.push(Drift::Triggers(report.triggers.clone()));
    }
    if report.actions != 1
        || !same_path(&report.command, &spec.command)
        || report.arguments != spec.arguments
    {
        out.push(Drift::Action);
    }
    if spec.arguments.starts_with("installed-service ") {
        let parent = spec
            .command
            .rsplit_once(['/', '\\'])
            .map(|(parent, _)| parent);
        if parent.is_none_or(|p| !same_path(p, &report.working_directory)) {
            out.push(Drift::Action);
        }
    }
    if !report.enabled {
        out.push(Drift::Disabled);
    }
    if !report.user_sid.eq_ignore_ascii_case(&spec.user_sid) {
        out.push(Drift::Principal(report.user_sid.clone()));
    }
    if !caller_has_read_execute(&report.sddl, &spec.user_sid) {
        out.push(Drift::CallerAccess);
    }
    out
}

/// Two Windows paths name the same file when they agree ignoring case and
/// separator spelling (the scheduler echoes `Execute` as registered).
fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| s.replace('/', "\\").trim_matches('"').to_ascii_lowercase();
    norm(a) == norm(b)
}

/// The digest that binds a plan file to the elevated child. Computed from the bytes
/// the parent WROTE (never a re-read), carried on the RunAs argv, re-derived by the
/// child from what it reads: a same-user process can rewrite a file in `%TEMP%`
/// between the write and the consent, but not the argv of a process already spawned
/// (Fable, review of #4232 — the elevated child would otherwise register a boot task
/// as ANY account, from a file anyone running as this user can edit).
pub fn plan_digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Does `sddl` grant `sid` read + execute on the task, with no explicit deny for it?
///
/// The scheduler stores a task's security as the task file's DACL; a grant of RX
/// reads as `(A;;0x1200a9;;;SID)` (FILE_GENERIC_READ|FILE_GENERIC_EXECUTE) or its
/// alias `FRFX`, and full access `FA` covers it. Any `(D;…;SID)` deny outranks a
/// grant, so it fails closed. Never reads inherited ACEs as the caller's own grant.
pub fn caller_has_read_execute(sddl: &str, sid: &str) -> bool {
    let sid_l = sid.to_ascii_lowercase();
    let mut granted = false;
    for ace in sddl.split('(').skip(1) {
        let ace = ace.trim_end_matches(')');
        let fields: Vec<&str> = ace.split(';').collect();
        if fields.len() < 6 || !fields[5].eq_ignore_ascii_case(&sid_l) {
            continue;
        }
        match fields[0] {
            "D" => return false,
            "A" => {
                let rights = fields[2].to_ascii_uppercase();
                // A hex mask is read as BITS: RX = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE
                // (0x1200a9); any mask containing them (full control 0x1f01ff included)
                // grants it — never a string match on one spelling (Cormac, #4232).
                const RX: u32 = 0x1200a9;
                let mask_grants = rights
                    .strip_prefix("0X")
                    .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                    .is_some_and(|mask| mask & RX == RX);
                granted |= mask_grants
                    || rights == "FA"
                    || rights == "GA"
                    || (rights.contains("FR") && rights.contains("FX"))
                    || (rights.contains("GR") && rights.contains("GX"));
            }
            _ => {}
        }
    }
    granted
}

/// The install verb's options. Bare `install` runs EVERY arm (Joel: "you want users
/// to remember almost nothing"); naming arms restricts it to those.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct InstallOptions {
    pub supervisor: bool,
    /// The CLI on PATH (`continuum`, `uu`) follows the installed release's CLI.
    pub cli: bool,
    /// The running core is the checkout's HEAD: build, stage, hand off when not.
    pub core: bool,
    /// airc is installed and its mesh supervisor (`airc join` from login) is registered.
    pub airc: bool,
    /// macOS only: the per-user LaunchAgent instead of the system LaunchDaemon (no sudo;
    /// cannot heal on a gui domain in on-demand-only mode — measured, IntelMac). The
    /// daemon is the default nobody has to remember; this is the explicit other choice.
    pub user: bool,
    /// Report drift and change nothing (exit non-zero when drifted).
    pub check: bool,
    /// The elevated child: register from `plan`, exit. Never spawns another elevation.
    pub elevated: bool,
    pub plan: Option<PathBuf>,
    /// SHA-256 (hex) of the plan bytes the parent wrote, carried on the RunAs argv —
    /// the one thing another same-user process cannot rewrite after the spawn.
    pub plan_sha: Option<String>,
}

impl InstallOptions {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.peekable();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--supervisor" if !options.supervisor => options.supervisor = true,
                "--cli" if !options.cli => options.cli = true,
                "--core" if !options.core => options.core = true,
                "--airc" if !options.airc => options.airc = true,
                "--user" if !options.user => options.user = true,
                "--check" if !options.check => options.check = true,
                "--elevated" if !options.elevated => options.elevated = true,
                "--plan" if options.plan.is_none() => {
                    let path = args.next().ok_or("install: --plan needs a path")?;
                    options.plan = Some(PathBuf::from(path));
                }
                "--plan-sha" if options.plan_sha.is_none() => {
                    let sha = args.next().ok_or("install: --plan-sha needs a hex digest")?;
                    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
                        return Err("install: --plan-sha is a 64-hex SHA-256".to_string());
                    }
                    options.plan_sha = Some(sha.to_ascii_lowercase());
                }
                "--supervisor" | "--cli" | "--core" | "--airc" | "--user" | "--check" | "--elevated" | "--plan" | "--plan-sha" => {
                    return Err(format!("duplicate option {arg}"))
                }
                _ => return Err(format!("unknown install option {arg}; use --check, or name arms: --supervisor --core --cli --airc")),
            }
        }
        if options.check && options.elevated {
            return Err("install: --check reads; --elevated writes — not both".to_string());
        }
        if options.elevated != options.plan.is_some()
            || options.elevated != options.plan_sha.is_some()
        {
            return Err("install: --elevated, --plan and --plan-sha go together (the elevated child registers exactly one plan, bound by its digest)".to_string());
        }
        if options.elevated && (options.cli || options.core || options.airc || options.user) {
            return Err(
                "install: the elevated child registers the supervisor plan only".to_string(),
            );
        }
        Ok(options)
    }

    /// Bare `install` = every arm.
    pub fn runs(&self, arm: Arm) -> bool {
        let named = self.supervisor || self.cli || self.core || self.airc;
        !named
            || match arm {
                Arm::Supervisor => self.supervisor,
                Arm::Core => self.core,
                Arm::Cli => self.cli,
                Arm::Airc => self.airc,
            }
    }
}

/// The arms of `install`, in the order they run: the supervisor must be prepared
/// before a core can be handed to it; the slot's CLI is fresh only after a stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arm {
    Supervisor,
    Core,
    Cli,
    /// The mesh the core talks through: continuum installs airc and makes sure it
    /// comes back after a reboot. airc stays separately installable and usable.
    Airc,
}

impl Arm {
    pub fn name(self) -> &'static str {
        match self {
            Arm::Supervisor => "supervisor",
            Arm::Core => "core",
            Arm::Cli => "cli",
            Arm::Airc => "airc",
        }
    }
}

/// What keeps this node off the mesh after a reboot, as far as continuum can see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AircDrift {
    /// No runnable `airc` on PATH.
    Missing,
    /// airc runs, but airc's own registrar says its login supervisor is absent,
    /// disabled, stale or for another binary (M5 2026-10-02: off the mesh for hours
    /// after a restart until a hand ran it). The registrar's words are carried.
    Unsupervised(String),
}

/// The pure rule. `supervisor_drift` is what airc's registrar (`--check` / `-Check`)
/// said was wrong, `None` when it reported converged. An absent airc has nothing to
/// supervise, so it is one drift, not two.
pub fn airc_drift(runs: bool, supervisor_drift: Option<String>) -> Vec<AircDrift> {
    match (runs, supervisor_drift) {
        (false, _) => vec![AircDrift::Missing],
        (true, Some(why)) => vec![AircDrift::Unsupervised(why)],
        (true, None) => Vec::new(),
    }
}

// The one launch policy for a child the user never sees lives in `crate::process`.
pub use crate::process::quiet_command;

// The scheduler boundary itself — the PowerShell runner, the task reads, the elevated
// child's retired registrar — lives in continuum-host/src/install/windows.rs now (card
// 77ec829d); this module re-exports it at the top so every existing path keeps working.
// What stays here is the judgment half over types that read the installed-release record,
// which cannot move: continuum-host depends on nothing in Continuum, and that record has
// consumers across engine and bin.

/// The judgment seam of `continuum install --supervisor` on Windows: given what the
/// scheduler reports for both tasks and the caller's SID, resolve the installed release —
/// the core task's description IS its descriptor — and return the drift verdict against
/// the contract. continuum-host's arm reads the tasks and injects this; a machine with no
/// installed release gets the refusal below, fail-closed before any plan exists. (The old
/// `descriptor_cli` closure was never read by the verb it served — the installed CLI comes
/// from the descriptor via the envelope — so it stayed dropped, card 77ec829d.)
pub fn judge_scheduled_tasks(
    core: &TaskReport,
    deploy: &TaskReport,
    sid: &str,
) -> Result<Vec<(&'static str, Drift)>, ArmError> {
    let cli = match crate::installed_release::envelope(&core.description).map_err(|why| ArmError::upstream(&why))? {
        Some(envelope) => {
            let home = PathBuf::from(std::env::var_os("USERPROFILE").ok_or_else(|| ArmError::reported(ArmFailureKind::Refused, "USERPROFILE is unset"))?).join(".continuum");
            let program_files = PathBuf::from(std::env::var_os("ProgramFiles").ok_or_else(|| ArmError::reported(ArmFailureKind::Refused, "ProgramFiles is unset"))?);
            envelope.validate(&home, &program_files, sid).map_err(|why| ArmError::upstream(&why))?;
            envelope.bootstrap
        }
        None => {
            return Err(ArmError::reported(ArmFailureKind::Refused, "Legacy supervisor needs one-time protected bootstrap provisioning through the shared installer; no task was changed"))
        }
    };
    let plan = SupervisorPlan {
        shell: core.command.clone(),
        arguments: core.arguments.clone(),
        description: core.description.clone(),
        user_sid: sid.to_string(),
        cli,
    };
    Ok(drift(&core, &deploy, &plan))
}

/// The plan the consent was given for, or a refusal: the bytes on disk must hash to
/// the digest on this process's argv. Pure and pinned — the one gate between "a file
/// in %TEMP%" and "a task that runs as some account at boot".
pub fn read_bound_plan(plan_path: &Path, plan_sha: &str) -> Result<SupervisorPlan, String> {
    let bytes = std::fs::read(plan_path)
        .map_err(|e| format!("cannot read the plan {}: {e}", plan_path.display()))?;
    let actual = plan_digest(&bytes);
    if !actual.eq_ignore_ascii_case(plan_sha) {
        return Err(format!(
            "the plan at {} is not the one the consent was given for (sha {} on argv, {actual} on disk) — refusing to register anything",
            plan_path.display(),
            &plan_sha[..12]
        ));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("the plan is not a SupervisorPlan: {e}"))
}

#[cfg(test)]
mod tests;
