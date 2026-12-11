//! Windows registrar invocation: powershell + register-autostart.ps1.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::RegistrarMode;

pub fn run_registrar(source_dir: &Path, airc_path: &Path, mode: RegistrarMode) -> (Result<(), String>, Option<String>) {
    let registrar = source_dir.join("windows").join("register-autostart.ps1");
    if !registrar.is_file() {
        return (Err(format!(
            "this airc predates its supervisor registrar ({} is missing); run `airc update`",
            registrar.display()
        )), None);
    }

    let root = std::env::var_os("SystemRoot").ok_or("SystemRoot is unset")?;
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

    let out = command.output().map_err(|e| format!("cannot run airc's supervisor registrar: {e}"));
    
    match out {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            if out.status.success() {
                (Ok(()), Some(stdout))
            } else {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                let err_msg = if stderr.is_empty() { 
                    format!("airc's registrar exited {}", out.status) 
                } else { 
                    stderr 
                };
                (Err(err_msg), None)
            }
        }
        Err(e) => (Err(e), None)
    }
}
