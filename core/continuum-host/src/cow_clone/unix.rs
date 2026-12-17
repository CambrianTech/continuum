use std::io;
use std::path::Path;

use super::FileClone;

#[cfg(target_os = "macos")]
pub fn cp_args() -> &'static [&'static str] {
    &["-cR"]
}

#[cfg(not(target_os = "macos"))]
pub fn cp_args() -> &'static [&'static str] {
    &["--reflink=auto", "-R"]
}

#[cfg(target_os = "macos")]
pub fn clone_file(from: &Path, to: &Path) -> io::Result<FileClone> {
    use std::os::unix::ffi::OsStrExt;
    let name = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    let (source, made) = (name(from)?, name(to)?);
    // SAFETY: both are NUL-terminated names that outlive the call.
    if unsafe { libc::clonefile(source.as_ptr(), made.as_ptr(), 0) } == 0 {
        return Ok(FileClone::Shared);
    }
    let why = io::Error::last_os_error();
    match why.raw_os_error() {
        Some(libc::ENOTSUP | libc::EXDEV) => Ok(FileClone::Unsupported),
        Some(_) | None => Err(why),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
pub fn clone_file(from: &Path, to: &Path) -> io::Result<FileClone> {
    use std::os::fd::AsRawFd;
    let source = std::fs::File::open(from)?;
    let made = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // SAFETY: both descriptors are open for the call, which takes the source's as its one argument.
    if unsafe { libc::ioctl(made.as_raw_fd(), libc::FICLONE, source.as_raw_fd()) } == 0 {
        return Ok(FileClone::Shared);
    }
    let why = io::Error::last_os_error();
    drop(made);
    std::fs::remove_file(to)?;
    match why.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::EXDEV | libc::EINVAL | libc::ENOTTY) => Ok(FileClone::Unsupported),
        Some(_) | None => Err(why),
    }
}

/// No cloning call is known here, so the caller is told and nothing is made.
#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "android")))]
pub fn clone_file(_from: &Path, _to: &Path) -> io::Result<FileClone> {
    Ok(FileClone::Unsupported)
}
