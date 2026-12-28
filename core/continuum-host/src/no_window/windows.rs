use std::os::windows::process::CommandExt;

pub(super) fn hide(command: &mut std::process::Command) {
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
}
