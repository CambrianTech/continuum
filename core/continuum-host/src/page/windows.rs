//! `GetSystemInfo`'s `dwPageSize`.

use std::io;

use windows_sys::Win32::System::SystemInformation::{GetSystemInfo, SYSTEM_INFO};

pub(super) fn size() -> io::Result<usize> {
    // SAFETY: SYSTEM_INFO is plain data; GetSystemInfo fills it and cannot fail.
    let mut info: SYSTEM_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out-pointer to a SYSTEM_INFO.
    unsafe { GetSystemInfo(&mut info) };
    usize::try_from(info.dwPageSize).map_err(|_| io::Error::other("a page size wider than this target's address"))
}
