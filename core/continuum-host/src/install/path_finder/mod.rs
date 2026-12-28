//! Finding a binary on PATH: `where` on Windows, its directories read on Unix.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Look up `name` on the user's PATH. Returns the first runnable entry whose `--version` succeeds.
pub fn find_on_path(name: &str) -> Option<std::path::PathBuf> {
    os::find(name)
}
