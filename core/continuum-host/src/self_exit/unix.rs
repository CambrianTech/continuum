//! `_exit(2)`: the process ends in the kernel; no `atexit`, no static destructor, no stdio flush.

pub(super) fn leave(code: i32) -> ! {
    // SAFETY: `_exit` takes no pointer and does not return.
    unsafe { libc::_exit(code) }
}
