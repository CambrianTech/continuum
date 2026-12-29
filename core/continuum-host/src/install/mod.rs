//! Platform-specific installer adapters for continuum-host.
//!
//! This module provides the unified interface that install.rs calls without any #[cfg]:
//! each platform's implementation lives in its own file, and mod.rs chooses one at the
//! module boundary. Ratchet rule: "OS differences belong inside the capability's adapter
//! within continuum-host (mod.rs holds logic once; unix.rs/windows.rs hold only the
//! differing calls), never interleaved here."
//!
//! Card 77ec829d (Fable's review of #6381): the install ARMS live here now — one set of
//! function names, every adapter implementing all of them (the real calls where this
//! platform has the capability; its own fact or refusal elsewhere). The bin branches on
//! no OS: it calls these names, and each adapter states its own compile-time facts
//! ([SERVICE_HANDOFF]) rather than comparing OS strings at runtime. The pure judgment
//! half of the Windows task registration stays in continuum-cli-lifecycle with the
//! installed-release record it reads — that record has consumers across engine and bin
//! and this crate depends on nothing in Continuum — and is injected into
//! [install_supervisor_arm] as a closure by the caller.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;
#[cfg(not(any(target_os = "macos", windows)))]
mod unix_generic;

// ---------------------------------------------------------------------------
// Public API — is_elevated, path_finder, registrar (existing)
// ---------------------------------------------------------------------------

/// Is the current process running as root (UID 0), or an equivalent elevated context?
pub fn is_elevated() -> bool {
    #[cfg(target_os = "macos")]
    return macos::is_elevated();

    #[cfg(windows)]
    return windows::is_elevated();

    #[cfg(not(any(target_os = "macos", windows)))]
    return unix_generic::is_elevated();
}

// ---------------------------------------------------------------------------
// Path finder (re-exported from submodule)
// ---------------------------------------------------------------------------

pub mod path_finder;
pub use path_finder::find_on_path;

// ---------------------------------------------------------------------------
// Registrar (re-exported from submodule)
// ---------------------------------------------------------------------------

pub mod registrar;
pub use registrar::{RegistrarMode, RegistrarOutcome, run_registrar};

// ---------------------------------------------------------------------------
// The install's drift checks — universal names with their real logic in this crate where
// the capability exists (card 77ec829d review item 3, second round): measuring engine or
// browser-release drift needs no type this crate cannot reach — a task's description is JSON
// it can read and the scripts live in the repo — so the earlier "bin injects its
// implementation" shape was one indirection too many. What only the bin knows (which engine
// slot `current` names) enters as one synchronous fact, so no call site branches on an OS
// and each adapter states this platform's own answer. A check that cannot run answers
// [InstallCheckError]: its words are reported where they happen and the channel carries the
// typed fact — never a bare String variant, never a silence read as "no drift".

/// An install drift check could not run: which one is the typed fact; its own words were
/// printed at the failing site, so nothing is dropped silently and no variant carries a
/// bare String. Err here is a read failure — callers fail the install with it, base's posture.
#[derive(Debug)]
pub enum InstallCheckError {
    /// The engine drift check could not run.
    Engine,
    /// The browser release check could not run.
    Browser,
}

impl std::fmt::Display for InstallCheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Engine => f.write_str("the engine drift check could not run; its words were reported where it failed"),
            Self::Browser => f.write_str("the browser release check could not run; its words were reported where it failed"),
        }
    }
}

impl std::error::Error for InstallCheckError {}

/// The one rendering of these typed failures into install's existing String channel: base shaped
/// the verb as Result<_, String>, and the review's direction is to render once — here, next to
/// the type — not at every call site. Inside this crate the error stays matchable; a caller on
/// the String channel takes it with a bare `?`.
impl From<InstallCheckError> for String {
    fn from(e: InstallCheckError) -> String { e.to_string() }
}

impl From<ArmError> for String {
    fn from(e: ArmError) -> String { e.to_string() }
}


// ---------------------------------------------------------------------------
// The platform facts the arms answer with, stated once per adapter.
// ---------------------------------------------------------------------------

/// Whether this machine's core is owned by a registered system service across a reboot.
/// Each adapter states its own fact at compile time (Fable, review of #6381: "a platform
/// fact is known at compile time and belongs to the adapter … never a string compare").
/// Windows: true — the ContinuumCore scheduled task owns the core. macOS: false — launchd
/// ownership is expressed by the supervisor arms themselves, and the reboot handoff waits
/// on the job rather than on a service handoff. Other platforms: false until an arm says
/// otherwise.

// ---------------------------------------------------------------------------
// The arm contracts: what every platform's install arms speak, held once.
// ---------------------------------------------------------------------------

/// What one arm of `install` found and did. The orchestrator sums these: a bare
/// `install` exits non-zero only when drift remains after every arm has run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ArmReport {
    /// Ways the arm's subject differed from the contract when read.
    pub drift_before: usize,
    /// Ways still differing after the arm ran (equal to `drift_before` under --check).
    pub drift_after: usize,
}

impl ArmReport {
    pub fn converged() -> Self {
        Self::default()
    }
    pub fn read_only(drift: usize) -> Self {
        Self {
            drift_before: drift,
            drift_after: drift,
        }
    }
}

/// Why an arm call failed. `OtherPlatform` is this platform's static refusal (the arm exists
/// on one OS only); `Failed` names what failed (`kind`, so a caller can match) and carries
/// the diagnosis words for Display and the operator.
///
/// The words are plain text, honestly: the scheduler boundary upstream (the PowerShell
/// runner and task reads in `windows.rs`) still answers with its own flattened strings, and
/// typing those is a change of its own — until it lands, wrapping the same text in a newtype
/// whose only job would be to satisfy a lint is the dishonest option (Fable, review of
/// #6381). The card that types the boundary's errors is named on this branch.
#[derive(Debug)]
pub enum ArmError {
    /// The arm exists on one platform only; this is that platform's own refusal, stated statically.
    OtherPlatform { refusal: &'static str },
    /// A dynamic failure: `kind` names what failed so a caller can match. The diagnosis words are
    /// NOT carried in the value — an error variant holding a bare String is exactly the shape this
    /// rule exists to end, and Fable's review of #6381 refused a newtype whose only job would be
    /// to satisfy it. [`ArmError::upstream`] and [`ArmError::reported`] print the words where the
    /// failure happens; the channel carries the matchable fact and nothing is dropped silently.
    Failed { kind: ArmFailureKind },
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
    /// The arm's own refusal after reading: the fact that stopped convergence — no installed
    /// release to converge, drift only the shared installer may provision. Distinct from an
    /// upstream call failing.
    Refused,
}

impl ArmError {
    /// Wrap an already-flattened upstream failure — a base runner's own words — reporting those
    /// words where they happen; the channel carries the typed fact (the same posture as
    /// [`InstallCheckError`]). The flattening happened below this layer.
    pub fn upstream(why: &str) -> Self {
        eprintln!("install: {why}");
        Self::Failed { kind: ArmFailureKind::UpstreamCall }
    }

    /// A failure whose words are composed at its site: reported there, and the typed `kind` is
    /// what travels to the caller that prints the receipt.
    pub fn reported(kind: ArmFailureKind, words: &str) -> Self {
        eprintln!("install: {words}");
        Self::Failed { kind }
    }
}

impl std::fmt::Display for ArmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OtherPlatform { refusal } => write!(f, "{refusal}"),
            Self::Failed { kind } => write!(f, "the arm step failed ({kind:?}); its words were reported where it happened"),
        }
    }
}

impl std::error::Error for ArmError {}

/// The scheduler's task names — the vocabulary of the Windows boundary. continuum-cli-lifecycle's
/// plan-and-drift judgment half re-exports these; they live here because the adapters' reads name them.
pub const CORE_TASK: &str = "ContinuumCore";
pub const DEPLOY_TASK: &str = "ContinuumDeploy";
/// How often the supervisor's sibling asks whether a deploy is owed.
pub const DEPLOY_EVERY_MIN: u32 = 10;

/// A task as the scheduler reports it, through one query — enough to judge drift
/// from the contract. `present: false` is the whole report for an absent task.
#[derive(Debug, Clone, Default, serde::Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TaskReport {
    pub present: bool,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub command: String,
    #[serde(default)]
    pub arguments: String,
    #[serde(default)]
    pub working_directory: String,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub state: String,
    /// `S4U`, `Interactive`, `Password`, `ServiceAccount`, …
    #[serde(default)]
    pub logon_type: String,
    /// `Limited` (= LeastPrivilege) or `Highest`.
    #[serde(default)]
    pub run_level: String,
    /// The principal resolved to a SID (empty when it could not be).
    #[serde(default)]
    pub user_sid: String,
    /// CIM class names: `MSFT_TaskBootTrigger`, `MSFT_TaskLogonTrigger`, `MSFT_TaskTimeTrigger`, …
    #[serde(default, deserialize_with = "string_or_seq")]
    pub triggers: Vec<String>,
    #[serde(default)]
    pub actions: u32,
    /// The task's security descriptor, SDDL.
    #[serde(default)]
    pub sddl: String,
}

/// PowerShell 5.1 serializes a one-element array property as a bare string; the
/// report must read either.
fn string_or_seq<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        One(String),
        Many(Vec<String>),
    }
    Ok(match <OneOrMany as serde::Deserialize>::deserialize(d)? {
        OneOrMany::One(s) => vec![s],
        OneOrMany::Many(v) => v,
    })
}

/// One way a registered task differs from the contract. Each names WHAT, so the
/// receipt can say what the elevation changed — or what it failed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drift {
    Absent,
    /// The principal outlives no session: anything but S4U dies with a logon.
    LogonType(String),
    /// Unprivileged, always.
    RunLevel(String),
    /// The wrong trigger class (a logon trigger needs a logon).
    Triggers(Vec<String>),
    /// Not the release/arguments the plan names, or not one action.
    Action,
    Disabled,
    /// Another principal's task.
    Principal(String),
    /// The caller cannot `schtasks /Run` it (`continuum start`'s handoff needs RX).
    CallerAccess,
}

/// What PowerShell said, as a human line. Under `-NonInteractive -EncodedCommand`
/// its stderr is CLIXML (`#< CLIXML <Objs …><S S="Error">…</S>`) with CR/LF
/// spelled `_x000D__x000A_`; a consent refusal reads as a 600-byte XML blob
/// unless it is unwrapped. Plain stderr passes through untouched.
///
/// A pure text operation, held at the contract layer: both Windows boundary runners use
/// it and its tests run on every machine, so gating it to one adapter would move the
/// test surface with it for no gain.
pub fn plain_stderr(raw: &str) -> String {
    if !raw.trim_start().starts_with("#< CLIXML") {
        return raw.trim().to_string();
    }
    let mut lines = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find("<S S=\"Error\">") {
        let body = &rest[start + "<S S=\"Error\">".len()..];
        let Some(end) = body.find("</S>") else { break };
        let text = body[..end]
            .replace("_x000D__x000A_", "")
            .replace("&gt;", ">")
            .replace("&lt;", "<")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&");
        let text = text.trim();
        // Keep the message lines; drop PowerShell's position/category trailer.
        if !text.is_empty()
            && !text.starts_with('+')
            && !text.starts_with("At line:")
            && !text.contains("CategoryInfo")
            && !text.contains("FullyQualifiedErrorId")
        {
            lines.push(text.to_string());
        }
        rest = &body[end..];
    }
    if lines.is_empty() {
        raw.trim().to_string()
    } else {
        lines.join(" ")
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

/// What the supervisor arm needs injected, in one place: each adapter uses what this OS owns
/// and ignores the rest, so the walk calls one name on every platform with no cfg at the call
/// site (Fable, review of #6381 finding 2).
pub struct SupervisorInjections {
    /// The Windows task registration's judgment half — cli-lifecycle owns the installed-release
    /// record it reads; a fn pointer because every caller passes the same pure judge.
    pub judge: fn(&TaskReport, &TaskReport, &str) -> Result<Vec<(&'static str, Drift)>, ArmError>,
    /// The macOS launchd registration's pieces (mode/domain already reflect check and --user);
    /// ignored where launchd does not own supervision.
    pub macos: MacosSupervisorArm,
}

// ---------------------------------------------------------------------------
// The arm surface: one set of names on every platform, chosen once at this
// module boundary. Each adapter implements all of them — the real calls where
// this platform has the capability, its own fact (None) or refusal elsewhere.
// The bin (`continuum install`) imports these and branches on no OS.
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;
#[cfg(not(any(target_os = "macos", windows)))]
use unix_generic as platform;

pub use platform::{
    add_dir_to_user_path, check_browser_drift, check_engine_drift, core_task_description,
    install_guard, install_supervisor, run_elevated_child, supervisor_status_arm,
    uninstall_macos_arm, user_choice_ok, user_path, CLI_ARM_PRESENT, ENGINE_IN_RELEASE, SERVICE_HANDOFF,
};

// The Windows scheduler boundary fns: consumed by continuum-cli-lifecycle's maintenance tree
// under the same cfg — they exist only where Task Scheduler does.
#[cfg(windows)]
pub use windows::{caller_sid, powershell, powershell_checked, run_installer_script, task_report, PowershellFailure};