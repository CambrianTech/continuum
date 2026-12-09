use std::fs::File;
use std::path::Path;

/// Created, then unlinked at once: the handle keeps the bytes, no name does.
pub(super) fn open_anonymous(path: &Path) -> std::io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)?;
    std::fs::remove_file(path)?;
    Ok(file)
}
