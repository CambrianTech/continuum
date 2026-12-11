//! Unix/macOS: find on PATH using `which`.

use std::path::{Path, PathBuf};
use std::process::Command;

pub fn find(name: &str) -> Option<PathBuf> {
    let out = Command::new("which").arg(name).output().ok()?;
    if !out.status.success() { return None; }
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    // Verify it runs: `--version` answers.
    if Command::new(&path).arg("--version").output().ok()?.status.success() {
        Some(path)
    } else {
        None
    }
}
