use windows_sys::Win32::Foundation::CloseHandle;
use windows_sys::Win32::System::Threading::{
    OpenProcess, SetPriorityClass, IDLE_PRIORITY_CLASS, PROCESS_SET_INFORMATION,
};

pub(super) fn below_the_foreground(pid: u32) -> std::io::Result<()> {
    // SAFETY: the handle is opened, used and closed here; `pid` is a child this process just spawned.
    unsafe {
        let process = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if process.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let set = SetPriorityClass(process, IDLE_PRIORITY_CLASS);
        let error = std::io::Error::last_os_error();
        CloseHandle(process);
        match set {
            0 => Err(error),
            _ => Ok(()),
        }
    }
}
