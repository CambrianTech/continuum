//! File handle operations that choose their own path — opened as a file descriptor, not through
//! an ORM or TrackedDir. Every caller passes the path it wants; the caller owns the directory
//! and decides retention. This is NOT durable placement: there is no staging, syncing or atomic
//! rename here, just opening a handle for reading or appending at a caller-chosen location.

use std::fs::OpenOptions;
use std::io;
use std::path::Path;

/// Opens `path` for appending (create if absent). Returns None on any error so callers that
/// only need optional logging never have to propagate io::Result through the consumer's flow.
pub fn open_append(path: &Path) -> Option<std::fs::File> {
    OpenOptions::new().create(true).append(true).open(path).ok()
}

/// Opens `path` for writing (create if absent), seeking to the end so every child append
/// starts after existing content. Unlike `.append(true)` this is needed on Windows where
/// FILE_APPEND_DATA without FILE_WRITE_DATA causes MSYS bash to exit 1 immediately.
pub fn open_write_seek_end(path: &Path) -> io::Result<std::fs::File> {
    use std::io::Seek;
    let mut file = OpenOptions::new().create(true).write(true).open(path)?;
    file.seek(std::io::SeekFrom::End(0))?;
    Ok(file)
}
