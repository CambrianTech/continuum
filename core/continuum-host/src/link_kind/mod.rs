//! Whether a directory entry is a link a walk must not follow: a symlink anywhere, and on Windows also any
//! reparse point (a junction or a mount point reads as a directory, not a symlink). The logic once here; each
//! OS's adapter holds only the attribute it reads. Seven walkers spelled the Windows half inline with a
//! `cfg(windows)` (card a46a71be names them); this is their one owner.

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod os;

/// True when `metadata` (from `symlink_metadata`, never `metadata`, which follows the link) is a link
/// a walk must not descend into.
pub fn is_link(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || os::is_reparse_point(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a walker descending through a link into a tree it does not own (and counting
    // or deleting it twice), or skipping a plain directory as if it were one.
    #[test]
    fn a_symlink_is_a_link_and_a_directory_is_not() {
        let dir = tempfile::tempdir().expect("test: temp dir"); // test fixture: a dir this test owns
        let real = dir.path().join("real");
        std::fs::create_dir(&real).expect("test: dir"); // test fixture
        assert!(!is_link(&std::fs::symlink_metadata(&real).expect("test: stat")), "a directory is not a link"); // test: just created
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&real, &link).expect("test: symlink"); // test fixture
            assert!(is_link(&std::fs::symlink_metadata(&link).expect("test: stat")), "a symlink is a link"); // test: just created
        }
    }
}
