//! `sysconf(_SC_PAGESIZE)`.

use std::io;

pub(super) fn size() -> io::Result<usize> {
    // SAFETY: sysconf reads a configuration value; it has no memory effects.
    let bytes = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(bytes).map_err(|_| io::Error::last_os_error())
}
