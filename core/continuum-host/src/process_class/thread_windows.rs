pub(super) fn feed_the_device() -> Result<(), super::RaiseRefusal> {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_HIGHEST,
    };
    // SAFETY: the pseudo-handle of the calling thread, raised within the process's own class.
    match unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) } {
        0 => Err(super::RaiseRefusal::Refused(std::io::Error::last_os_error())),
        _ => Ok(()),
    }
}
