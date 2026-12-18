use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{GetFileAttributesW, SetFileAttributesW, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, INVALID_FILE_ATTRIBUTES};

fn wide(dir: &Path) -> Vec<u16> {
    dir.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn attributes(path: &[u16]) -> std::io::Result<u32> {
    // SAFETY: `path` is NUL-terminated and lives across the call.
    let attributes = unsafe { GetFileAttributesW(path.as_ptr()) };
    if attributes == INVALID_FILE_ATTRIBUTES { Err(std::io::Error::last_os_error()) } else { Ok(attributes) }
}

/// The Windows Search indexer skips a directory marked not-content-indexed.
pub(super) fn exclude(dir: &Path) -> std::io::Result<()> {
    let path = wide(dir);
    let current = attributes(&path)?;
    // SAFETY: `path` is NUL-terminated and lives across the call.
    let set = unsafe { SetFileAttributesW(path.as_ptr(), current | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED) };
    if set != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// The mirror: the indexer reads the directory again.
pub(super) fn include(dir: &Path) -> std::io::Result<()> {
    let path = wide(dir);
    let current = attributes(&path)?;
    // SAFETY: `path` is NUL-terminated and lives across the call.
    let set = unsafe { SetFileAttributesW(path.as_ptr(), current & !FILE_ATTRIBUTE_NOT_CONTENT_INDEXED) };
    if set != 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

pub(super) fn is_excluded(dir: &Path) -> bool {
    attributes(&wide(dir)).is_ok_and(|current| current & FILE_ATTRIBUTE_NOT_CONTENT_INDEXED != 0)
}
