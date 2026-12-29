use std::path::Path;

/// Time Machine's exclusion: the attribute `tmutil addexclusion` writes, a binary plist of the string
/// "com.apple.backupd" (bytes read back from `tmutil addexclusion` on macOS 26, 2026-12-06), set directly so no
/// process is spawned. It travels with the directory, so a moved cache stays excluded.
#[cfg(target_os = "macos")]
const TIME_MACHINE_EXCLUSION: (&str, &[u8]) = (
    "com.apple.metadata:com_apple_backup_excludeItem",
    &[
        0x62, 0x70, 0x6C, 0x69, 0x73, 0x74, 0x30, 0x30, 0x5F, 0x10, 0x11, 0x63, 0x6F, 0x6D, 0x2E, 0x61, 0x70, 0x70, 0x6C,
        0x65, 0x2E, 0x62, 0x61, 0x63, 0x6B, 0x75, 0x70, 0x64, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x01, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x1C,
    ],
);

/// iCloud Drive's exclusion (macOS 14+): a folder carrying this attribute is not synced by the file provider, so a
/// derived tree or a repository under ~/Documents or ~/Desktop does not fill the user's iCloud.
#[cfg(target_os = "macos")]
const CLOUD_SYNC_EXCLUSION: (&str, &[u8]) = ("com.apple.fileprovider.ignore#P", b"1");

#[cfg(target_os = "macos")]
fn set_attribute(path: &std::ffi::CStr, (name, value): (&str, &[u8])) -> std::io::Result<()> {
    let name = std::ffi::CString::new(name).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: both strings are NUL-terminated and live across the call; value is a valid slice of its length.
    let set = unsafe { libc::setxattr(path.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
    if set == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

#[cfg(target_os = "macos")]
fn c_path(dir: &Path) -> std::io::Result<std::ffi::CString> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(dir.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))
}

#[cfg(target_os = "macos")]
pub(super) fn exclude(dir: &Path) -> std::io::Result<()> {
    let path = c_path(dir)?;
    set_attribute(&path, TIME_MACHINE_EXCLUSION)?;
    set_attribute(&path, CLOUD_SYNC_EXCLUSION)
}

#[cfg(target_os = "macos")]
fn remove_attribute(path: &std::ffi::CStr, (name, _): (&str, &[u8])) -> std::io::Result<()> {
    let name = std::ffi::CString::new(name).map_err(|_| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
    // SAFETY: both strings are NUL-terminated and live across the call.
    let removed = unsafe { libc::removexattr(path.as_ptr(), name.as_ptr(), 0) };
    if removed == 0 {
        return Ok(());
    }
    let failed = std::io::Error::last_os_error();
    if failed.raw_os_error() == Some(libc::ENOATTR) { Ok(()) } else { Err(failed) } // never set: nothing to remove
}

#[cfg(target_os = "macos")]
pub(super) fn include(dir: &Path) -> std::io::Result<()> {
    let path = c_path(dir)?;
    remove_attribute(&path, TIME_MACHINE_EXCLUSION)?;
    remove_attribute(&path, CLOUD_SYNC_EXCLUSION)
}

#[cfg(target_os = "macos")]
pub(super) fn is_excluded(dir: &Path) -> bool {
    let (name, _) = TIME_MACHINE_EXCLUSION;
    let (Ok(path), Ok(name)) = (c_path(dir), std::ffi::CString::new(name)) else { return false };
    // SAFETY: a size query (null buffer, length 0) on NUL-terminated strings that live across the call.
    unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0, 0, 0) > 0 }
}

/// Linux has no system indexer or system backup; the tag is the whole exclusion.
#[cfg(not(target_os = "macos"))]
pub(super) fn exclude(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub(super) fn include(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(target_os = "macos"))]
pub(super) fn is_excluded(_dir: &Path) -> bool {
    true
}
