//! macOS registrar invocation: bash + register-autostart.sh.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{RegistrarMode};

pub fn run_registrar(source_dir: &Path, airc_path: &Path, mode: RegistrarMode) -> Result<(), String> {
    let registrar = source_dir.join("unix").join("register-autostart.sh");
    if !registrar.is_file() {
        return Err(format!(
            "this airc predates its supervisor registrar ({} is missing); run `airc update`",
            registrar.display()
        ));
    }

    let mut command = Command::new("bash");
    command.arg(&registrar).arg(airc_path);
    if mode == RegistrarMode::Check {
        command.arg("--check");
    }

    let out = command.output().map_err(|e| format!("cannot run airc's supervisor registrar: {e}"))?;
    
    if out.status.success() {
        return Ok(());
    }
    
    let said = String::from_utf8_lossy(&out.stderr).trim().to_string();
    Err(if said.is_empty() { 
        format!("airc's registrar exited {}", out.status) 
    } else { 
        said 
    })
}
