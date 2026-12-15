//! Windows registrar invocation: powershell + register-autostart.ps1.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{RegistrarCause, RegistrarMode, RegistrarOutcome};

pub fn run_registrar(source_dir: &Path, airc_path: &Path, mode: RegistrarMode) -> RegistrarOutcome {
    let registrar = source_dir.join("windows").join("register-autostart.ps1");
    if !registrar.is_file() {
        return RegistrarOutcome::CouldNotRun { cause: RegistrarCause::ScriptMissing { path: registrar } };
    }

    let Some(root) = std::env::var_os("SystemRoot") else {
        return RegistrarOutcome::CouldNotRun { cause: RegistrarCause::MissingEnvironment { var: "SystemRoot" } };
    };
    let shell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");

    let mut command = Command::new(shell);
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "RemoteSigned", "-File"])
        .arg(&registrar)
        .arg("-AircPath")
        .arg(airc_path)
        // Native module discovery across pwsh callers, as the scheduler seam does.
        .env_remove("PSModulePath");
    if mode == RegistrarMode::Check {
        command.arg("-Check");
    }

    match command.output() {
        Ok(out) => {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout).to_string();
                RegistrarOutcome::Converged { stdout: Some(stdout) }
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let stderr = stderr.trim();
                RegistrarOutcome::Drifted {
                    stderr: (!stderr.is_empty()).then(|| stderr.to_string()),
                    code: out.status.code(),
                }
            }
        }
        Err(e) => RegistrarOutcome::CouldNotRun { cause: RegistrarCause::Spawn(e) },
    }
}