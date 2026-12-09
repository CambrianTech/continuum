//! Whether a directory entry names another place: a symlink anywhere, and on Windows also a reparse point (a junction).
//! A walk never follows one; one definition for every walk and root check.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// `metadata` (from `symlink_metadata`, never `metadata`) describes an entry that names another place.
pub fn is_redirect(metadata: &std::fs::Metadata) -> bool {
    metadata.file_type().is_symlink() || os::is_reparse_point(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a walk that follows a link out of the tree it measures or deletes, or a plain directory
    // mistaken for one
    #[test]
    fn a_link_is_a_redirect_and_a_directory_is_not() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("real");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_redirect(&std::fs::symlink_metadata(&dir).unwrap()));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&dir, root.path().join("link")).unwrap();
            assert!(is_redirect(
                &std::fs::symlink_metadata(root.path().join("link")).unwrap()
            ));
        }
    }
}
