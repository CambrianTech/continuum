//! macOS registrar invocation: bash + register-autostart.sh.

use std::path::Path;
use std::process::Command;

use super::{RegistrarCause, RegistrarMode, RegistrarOutcome};

pub fn run_registrar(source_dir: &Path, airc_path: &Path, mode: RegistrarMode) -> RegistrarOutcome {
    let registrar = source_dir.join("unix").join("register-autostart.sh");
    if !registrar.is_file() {
        return RegistrarOutcome::CouldNotRun { cause: RegistrarCause::ScriptMissing { path: registrar } };
    }

    let mut command = Command::new("bash");
    command.arg(&registrar).arg(airc_path);
    if mode == RegistrarMode::Check {
        command.arg("--check");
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