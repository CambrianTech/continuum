//! Running airc's supervisor registrar (`register-autostart.sh` / `register-autostart.ps1`).
//!
//! The macOS arm invokes bash + register-autostart.sh; the Windows arm invokes powershell
//! with register-autostart.ps1. Both modes (Check, Repair) are handled by this adapter so
//! install.rs never contains a platform branch for registrar invocation.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Registrar mode: read-only check or repair/register.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RegistrarMode {
    /// Read only: `--check` / `-Check`. Never elevates.
    Check,
    /// Register or repair; on Windows the registrar asks for elevation only if the
    /// existing task needs it, through its own consent path.
    Repair,
}

/// What the registrar answered — facts a caller can match on, never flattened text. The
/// failure modes are the variants and each carries its cause typed; the registrar's own
/// words travel as display data (`stdout`, `stderr`), the same way [`RegistrarOutcome::Converged`]
/// carries them on success. This is an outcome of a rail operation (like the stop protocol's
/// `GracefulStop`), not an error enum: "drifted" is an answer, not a breakdown.
#[derive(Debug)]
pub enum RegistrarOutcome {
    /// The registrar ran and reported convergence; `stdout` carries its words for display.
    Converged { stdout: Option<String> },
    /// The registrar ran and reported drift (or exited non-zero); `stderr` is the registrar's
    /// own words when it wrote any, `code` its exit status.
    Drifted { stderr: Option<String>, code: Option<i32> },
    /// The registrar could not run at all — a missing script, an absent environment variable,
    /// or a spawn failure; `cause` says which, typed.
    CouldNotRun { cause: RegistrarCause },
}

/// Why the registrar could not run, with the fact that names it.
#[derive(Debug)]
pub enum RegistrarCause {
    /// This airc predates its supervisor registrar; the path is the script that should be there.
    ScriptMissing { path: std::path::PathBuf },
    /// The environment this adapter reads from is absent (a variable the shell path needs).
    MissingEnvironment { var: &'static str },
    /// Spawning the shell failed; the OS reason travels typed.
    Spawn(std::io::Error),
}

impl std::fmt::Display for RegistrarOutcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Converged { .. } => write!(f, "the registrar reports the login supervisor converged"),
            Self::Drifted { stderr, code } => match (stderr, code) {
                (Some(words), _) => write!(f, "{}", words.trim()),
                (None, Some(code)) => write!(f, "airc's registrar exited with status {code}"),
                (None, None) => write!(f, "airc's registrar reported drift without words or a status"),
            },
            Self::CouldNotRun { cause } => write!(f, "{cause}"),
        }
    }
}

impl std::fmt::Display for RegistrarCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ScriptMissing { path } => write!(
                f,
                "this airc predates its supervisor registrar ({} is missing); run `airc update`",
                path.display()
            ),
            Self::MissingEnvironment { var } => write!(f, "{var} is unset; the registrar's shell path cannot be located"),
            Self::Spawn(e) => write!(f, "cannot run airc's supervisor registrar: {e}"),
        }
    }
}

impl std::error::Error for RegistrarCause {}

/// Run airc's supervisor registrar from the checkout identified by `source_dir` (the directory
/// containing `.airc/install-source`). The answer is what the registrar said — converged,
/// drifted, or unable to run — with its words as display data on the outcome.
pub fn run_registrar(source_dir: &std::path::Path, airc_path: &std::path::Path, mode: RegistrarMode) -> RegistrarOutcome {
    os::run_registrar(source_dir, airc_path, mode)
}