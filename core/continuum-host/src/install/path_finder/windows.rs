//! Windows: find on PATH using `where`.

use std::path::{Path, PathBuf};
use std::process::Command;

pub fn find(name: &str) -> Option<PathBuf> {
    let out = Command::new("where").arg(name).output().ok()?;
    if !out.status.success() { return None; }
    // `where` returns one path per line; take the first.
    let path = PathBuf::from(String::from_utf8_lossy(&out.stdout).lines().next()?.trim());
    // Verify it runs: `--version` answers.
    if Command::new(&path).arg("--version").output().ok()?.status.success() {
        Some(path)
    } else {
        None
    }
}
