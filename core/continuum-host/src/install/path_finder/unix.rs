//! Unix/macOS: find on PATH by reading its directories.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Command;

pub fn find(name: &str) -> Option<PathBuf> {
    let path = first(&std::env::var_os("PATH")?, name)?;
    // Verify it runs: `--version` answers.
    Command::new(&path).arg("--version").output().ok()?.status.success().then_some(path)
}

/// The first file named `name` in `path`'s directories that may be executed: the one a shell would run.
fn first(path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path).map(|dir| dir.join(name)).find(|at| {
        // a directory that is not there, or cannot be read, holds nothing a shell would find either
        at.metadata().is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a file that cannot run, or a directory of that name, taken for the program behind it on PATH.
    #[test]
    fn the_program_found_is_the_first_that_may_run() {
        let root = tempfile::tempdir().expect("test: a dir");
        let dirs = ["absent", "a-directory", "not-executable", "first", "second"].map(|name| root.path().join(name));
        for dir in &dirs[1..] {
            std::fs::create_dir(dir).expect("test: made");
        }
        std::fs::create_dir(dirs[1].join("tool")).expect("test: made");
        for (dir, mode) in dirs[2..].iter().zip([0o644, 0o755, 0o755]) {
            std::fs::write(dir.join("tool"), b"").expect("test: written");
            std::fs::set_permissions(dir.join("tool"), std::fs::Permissions::from_mode(mode)).expect("test: set");
        }
        let path = std::env::join_paths(&dirs).expect("test: a PATH");
        assert_eq!(first(&path, "tool"), Some(dirs[3].join("tool")));
        assert_eq!(first(&path, "another"), None);
    }
}
