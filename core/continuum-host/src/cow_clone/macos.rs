//! APFS: `clonefile` for one file, `cp -c` for a tree.

use std::io;
use std::path::Path;

pub fn cp_args() -> &'static [&'static str] {
    &["-cR"]
}

pub fn clone_file(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let name = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(io::Error::from);
    let (source, made) = (name(from)?, name(to)?);
    // SAFETY: both are NUL-terminated names that outlive the call.
    if unsafe { libc::clonefile(source.as_ptr(), made.as_ptr(), 0) } == 0 {
        return Ok(());
    }
    let why = io::Error::last_os_error();
    match why.raw_os_error() {
        Some(libc::ENOTSUP) => Err(io::ErrorKind::Unsupported.into()),
        Some(_) | None => Err(why),
    }
}
