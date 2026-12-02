//! A directory tree cloned copy-on-write where the volume can: APFS clonefile on macOS, a btrfs/XFS reflink on Linux
//! (a plain copy where the volume cannot). Instant and sharing every block until written, so a per-run world costs no
//! disk until it diverges. The logic once here; each adapter holds only its OS's call. Its first caller is the
//! academy's per-run eval world (card ea0cc485 moved the OS branch out of it).

use std::io;
use std::path::Path;

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), path = "other.rs")]
mod os;

/// Why a tree was not cloned.
#[derive(Debug)]
pub enum CloneRefused {
    /// The clone could not run (no `cp`, or this OS has no adapter).
    Spawn(io::Error),
    /// It ran and failed: its exit status and what it said.
    Failed { status: std::process::ExitStatus, stderr: String },
}

impl std::fmt::Display for CloneRefused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloneRefused::Spawn(error) => write!(f, "the tree clone could not run: {error}"),
            CloneRefused::Failed { status, stderr } => write!(f, "the tree clone failed ({status}): {stderr}"),
        }
    }
}

impl std::error::Error for CloneRefused {}

/// Clone the tree `from` to the new path `to`.
pub fn clone(from: &Path, to: &Path) -> Result<(), CloneRefused> {
    let output = os::command(from, to).map_err(CloneRefused::Spawn)?.output().map_err(CloneRefused::Spawn)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(CloneRefused::Failed { status: output.status, stderr: String::from_utf8_lossy(&output.stderr).into_owned() })
    }
}
