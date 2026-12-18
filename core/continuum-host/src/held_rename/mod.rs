//! Moving a directory aside while handles inside it are open and locked. Unix renames it atomically on one filesystem
//! with the handles still held, so an exclusion (a build lock) can span the move; Windows refuses to rename a directory
//! holding an open handle, so there the move is a typed refusal the caller defers on, never a race.

use std::path::Path;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Why the move did not happen.
#[derive(Debug)]
pub enum NotMoved {
    /// The rename itself failed.
    Failed(std::io::Error),
    /// This OS cannot move a directory while a handle inside it is open.
    Unsupported,
}

/// Rename `from` to `to` while the caller holds handles inside `from`.
pub fn rename_held(from: &Path, to: &Path) -> Result<(), NotMoved> {
    os::rename_held(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a held handle that stops the move on Unix (the take would never span the build lock), or a
    // Windows move attempted under a held handle instead of refused
    #[test]
    fn a_directory_moves_with_a_locked_file_inside_it_where_the_os_allows() {
        let root = tempfile::tempdir().unwrap();
        let from = root.path().join("target");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::write(from.join(".cargo-lock"), b"").unwrap();
        let held = std::fs::File::open(from.join(".cargo-lock")).unwrap();
        held.try_lock().unwrap();
        let moved = rename_held(&from, &root.path().join("parked"));
        if cfg!(unix) {
            assert!(moved.is_ok() && root.path().join("parked/.cargo-lock").is_file());
        } else {
            assert!(matches!(moved, Err(NotMoved::Unsupported)));
        }
    }
}
