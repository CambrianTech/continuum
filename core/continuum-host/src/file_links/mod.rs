//! **An entry that names another place is never weighed as its own bytes.**
//!
//! What differs by OS is only how a link announces itself: every OS says "symlink" through
//! the file type, but Windows additionally carries junctions and volume mount points —
//! reparse points — which std exposes only through the file's attribute bits. The contract
//! (a walk that measures bytes skips what names another place) lives here once; the differing
//! call is in `unix.rs`/`windows.rs`, per the os_branches rule this module exists to serve.
//!
//! Before this, every walker carried its own inline copy of the same attribute check:
//! disk_reporters' citizen walk, disk_eviction's cache validation ("one definition for the
//! root check and the tree walk" it said, in three files). One capability, one adapter.

use std::fs::Metadata;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Whether this entry names another place: a symlink on every OS, and on Windows junctions
/// and mount points (reparse points) too. A walk that measures bytes skips what this says
/// yes to, so no tree ever counts — or follows — another directory's through it.
pub fn names_another_place(metadata: &Metadata) -> bool {
    metadata.file_type().is_symlink() || os::reparse_point(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a plain file counted as an indirection — every walk would skip real data.
    #[test]
    fn a_plain_file_is_not_an_indirection() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a");
        std::fs::write(&file, b"one").unwrap();
        assert!(!names_another_place(&std::fs::symlink_metadata(&file).unwrap()));
    }

    // what this catches: a link counted as data — its target's bytes weighed through it.
    #[test]
    fn a_symlink_names_another_place() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, b"one").unwrap();
        let link = dir.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &link).unwrap();
        #[cfg(windows)]
        if let Err(error) = std::os::windows::fs::symlink_file(&target, &link) {
            eprintln!("UNVERIFIED: Windows symlink needs the privilege this runner lacks: {error}");
            return;
        }
        assert!(names_another_place(&std::fs::symlink_metadata(&link).unwrap()));
    }
}