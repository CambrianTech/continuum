//! A child that opens no console window. Windows gives a console program it starts a window of its own
//! unless it is created with `CREATE_NO_WINDOW` (a deploy's helpers flashing on the desktop, a hidden
//! service's children each opening one); other OSes open none, so there is nothing to hide.

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod os;

/// Start `command`'s process without a console window.
pub fn hide(command: &mut std::process::Command) {
    os::hide(command)
}
