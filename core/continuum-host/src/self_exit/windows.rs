//! `TerminateProcess` on this process: no `atexit`, no static destructor, no DLL detach.

use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};

pub(super) fn leave(code: i32) -> ! {
    // SAFETY: the pseudo-handle of the current process is always valid and needs no close.
    unsafe { TerminateProcess(GetCurrentProcess(), code as u32) };
    // TerminateProcess on oneself does not return; were it refused, this thread parks for good.
    loop {
        std::thread::park();
    }
}
