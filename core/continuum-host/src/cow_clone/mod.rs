//! Copying a tree, or one file, as a copy-on-write clone. What differs by OS is the call that clones one file and the `cp` spelling that asks the
//! filesystem for one (APFS clonefile on macOS, reflink on btrfs/XFS elsewhere, a plain recursive
//! copy where the filesystem has no clones); callers build the command once, here's the arguments.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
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

/// Clone the file at `from` to `to`, which must not exist: metadata only, whatever its length (a 7.6 GB file holding
/// 3 GB took 2 ms and no space on the M5's APFS, 2026-12-17 14:33Z), and a write to either is the writer's alone. Never a
/// byte copy: `ErrorKind::Unsupported` where the filesystem shares no blocks, and then `to` is not made.
pub fn clone_file(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    os::clone_file(from, to)
}

/// Whether files in `dir` can be cloned, as its filesystem answers: one small file of ours is cloned there and both are
/// removed. Asked once by whoever picks an adapter by it; `dir` is the caller's own, so the names are free.
pub fn clones_files(dir: &std::path::Path) -> std::io::Result<bool> {
    let trial = tempfile::tempdir_in(dir)?;
    let (from, to) = (trial.path().join("from"), trial.path().join("to"));
    std::fs::write(&from, b"a clone's trial")?;
    match clone_file(&from, &to) {
        Ok(()) => Ok(true),
        Err(why) if why.kind() == std::io::ErrorKind::Unsupported => Ok(false),
        Err(why) => Err(why),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a clone whose writes reach the file it was cloned from, a clone over an existing file, or a
    // filesystem that clones nothing leaving a file behind or answering that it does
    #[test]
    fn a_cloned_file_is_its_own_from_the_first_write() {
        let dir = tempfile::tempdir().expect("a directory");
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        std::fs::write(&from, vec![7u8; 1 << 20]).expect("written");
        let cloned = clone_file(&from, &to);
        assert_eq!(clones_files(dir.path()).expect("answered"), cloned.is_ok());
        assert_eq!(to.exists(), cloned.is_ok());
        if cloned.is_ok() {
            assert_eq!(std::fs::read(&to).expect("read"), vec![7u8; 1 << 20]);
            std::fs::write(&to, b"hers").expect("written");
            assert_eq!(std::fs::read(&from).expect("read"), vec![7u8; 1 << 20]);
            assert!(clone_file(&from, &to).is_err(), "never over a file that is there");
            assert_eq!(std::fs::read(&to).expect("read"), b"hers");
        }
    }

    // what this catches: a spelling that is not recursive (the exam's world would be an empty dir)
    #[test]
    fn the_clone_is_recursive() {
        assert!(cp_args().iter().any(|a| a.ends_with('R')));
    }
}
