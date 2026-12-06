use std::path::PathBuf;

/// An open file cannot be unlinked here: its name goes when the capture ends.
pub(super) struct Cleanup(PathBuf);

impl Cleanup {
    pub(super) fn detach(path: PathBuf) -> Self {
        Cleanup(path)
    }
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}
