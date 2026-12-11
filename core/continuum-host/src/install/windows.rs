//! Windows: elevated detection via IsUserAnAdmin (Shell32.dll).

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Security::{CreateRestrictedToken, TOKEN_ADJUST_GROUPS, TOKEN_ALL_ACCESS};
use windows_sys::Win32::System::Threading::{OpenProcessToken, GetCurrentProcess};

#[link(name = "shell32")]
extern "C" {
    fn IsUserAnAdmin() -> i32;
}

pub fn is_elevated() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}
