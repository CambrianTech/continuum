//! Hands a URL to the desktop's default browser. What differs by OS is the program that does it
//! (`open` on macOS, `xdg-open` on Linux); Windows has none wired, so it reports nothing opened.

use std::io;

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Asks the desktop to open `url`. `Ok(false)` when this host has no opener wired; `Err` when the
/// opener could not be started.
pub fn open_url(url: &str) -> io::Result<bool> {
    os::open_url(url)
}
