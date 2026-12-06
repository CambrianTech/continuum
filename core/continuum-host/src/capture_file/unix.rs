use std::path::PathBuf;

/// Nothing to do at the end: the name is gone the moment the file opens.
pub(super) struct Cleanup;

impl Cleanup {
    pub(super) fn detach(path: PathBuf) -> Self {
        // an unlink that fails leaves one empty temp file; the capture works either way
        let _ = std::fs::remove_file(&path);
        Cleanup
    }
}
