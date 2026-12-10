//! The host's memory page: the unit the OS maps, pages in and out, and reports residency by. One owner
//! of the size, read from the OS once per call (it never changes while a process runs); its unix.rs and
//! windows.rs hold only the call.

use std::io;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// The OS's page size in bytes.
pub fn size() -> io::Result<usize> {
    os::size().and_then(|bytes| if bytes > 0 { Ok(bytes) } else { Err(io::Error::other("the OS reported a page of zero bytes")) })
}
