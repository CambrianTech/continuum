//! Copying a tree as a copy-on-write clone. What differs by OS is the `cp` spelling that asks the
//! filesystem for one (APFS clonefile on macOS, reflink on btrfs/XFS elsewhere, a plain recursive
//! copy where the filesystem has no clones); callers build the command once, here's the arguments.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The arguments that make `cp <src> <dst>` clone a directory tree, recursively, with block
/// sharing where the filesystem supports it.
fn cp_args() -> &'static [&'static str] {
    os::cp_args()
}

/// Why a tree was not cloned.
#[derive(Debug, thiserror::Error)]
pub enum CloneRefused {
    #[error("cp did not start to clone {from}: {why}")]
    Unstarted { from: std::path::PathBuf, why: std::io::Error },
    #[error("cp did not clone {from}: {stderr}")]
    Unfinished { from: std::path::PathBuf, stderr: String },
}

/// Clone the tree at `from` to `to` (which must not exist), recursively, sharing blocks where the filesystem can. The
/// one place a tree is cloned: every caller that needs a world, a home or a workspace copied comes here.
pub fn clone_tree(from: &std::path::Path, to: &std::path::Path) -> Result<(), CloneRefused> {
    let out = std::process::Command::new("cp").args(cp_args()).arg(from).arg(to).output()
        .map_err(|why| CloneRefused::Unstarted { from: from.to_path_buf(), why })?;
    if out.status.success() {
        return Ok(());
    }
    Err(CloneRefused::Unfinished { from: from.to_path_buf(), stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a spelling that is not recursive (the exam's world would be an empty dir)
    #[test]
    fn the_clone_is_recursive() {
        assert!(cp_args().iter().any(|a| a.ends_with('R')));
    }
}
