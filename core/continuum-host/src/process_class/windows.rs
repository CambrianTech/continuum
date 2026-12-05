pub(super) fn below_the_foreground(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(windows_sys::Win32::System::Threading::IDLE_PRIORITY_CLASS);
}
