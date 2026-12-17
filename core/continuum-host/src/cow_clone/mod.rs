//! Copying a tree, or one file, as a copy-on-write clone. What differs by OS is the `cp` spelling that asks the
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

/// What became of a file asked to be cloned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum FileClone {
    /// `to` holds `from`'s bytes and shares its blocks: a write to either is the writer's alone.
    Shared,
    /// This filesystem shares no blocks between files (NTFS, ext4), or the two are on different ones: `to` was not made.
    Unsupported,
}

/// Clone the file at `from` to `to`, which must not exist: metadata only, whatever its length (a 7.6 GB file holding
/// 3 GB took 2 ms and no space on the M5's APFS, 2026-12-17 14:33Z). Never a byte copy: where the filesystem cannot, it
/// says so and the caller decides.
pub fn clone_file(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<FileClone> {
    os::clone_file(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a clone whose writes reach the file it was cloned from, a clone over an existing file, or a
    // refused clone that leaves a file behind
    #[test]
    fn a_cloned_file_is_its_own_from_the_first_write() {
        let dir = tempfile::tempdir().expect("a directory");
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::write(&from, vec![7u8; 1 << 20]).expect("written");
        match clone_file(&from, &to).expect("answered") {
            FileClone::Shared => {
                assert_eq!(std::fs::read(&to).expect("read"), vec![7u8; 1 << 20]);
                std::fs::write(&to, b"hers").expect("written");
                assert_eq!(std::fs::read(&from).expect("read"), vec![7u8; 1 << 20]);
                assert!(clone_file(&from, &to).is_err(), "never over a file that is there");
                assert_eq!(std::fs::read(&to).expect("read"), b"hers");
            }
            FileClone::Unsupported => assert!(!to.exists()),
        }
        #[cfg(target_os = "macos")]
        assert!(to.exists(), "APFS clones");
    }

    // what this catches: a spelling that is not recursive (the exam's world would be an empty dir)
    #[test]
    fn the_clone_is_recursive() {
        assert!(cp_args().iter().any(|a| a.ends_with('R')));
    }
}
