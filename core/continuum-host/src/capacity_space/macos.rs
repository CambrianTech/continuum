use std::ffi::{CStr, CString, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::Path;

use super::Space;

/// The APFS container a mount's device belongs to. A mount the kernel cannot describe, one of another filesystem,
/// or one whose device is no disk (devfs, an automount map, a network share) owns its capacity as far as this
/// read can prove.
pub(super) fn of(mount: &Path) -> Space {
    let Ok(path) = CString::new(mount.as_os_str().as_bytes()) else { return Space::Own };
    let mut described = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `described` is a writable statfs the kernel fills whole on success.
    if unsafe { libc::statfs(path.as_ptr(), described.as_mut_ptr()) } != 0 {
        return Space::Own;
    }
    // SAFETY: statfs returned 0, so every field is written.
    let described = unsafe { described.assume_init() };
    // SAFETY: the kernel NUL-terminates `f_fstypename` and `f_mntfromname` inside their fixed arrays.
    let (kind, device) = unsafe { (CStr::from_ptr(described.f_fstypename.as_ptr()), CStr::from_ptr(described.f_mntfromname.as_ptr())) };
    match shared(kind.to_bytes(), device.to_bytes()) {
        Some(name) => Space::Shared(OsString::from_vec(name.to_vec())), // cold: once per mount per drive listing
        None => Space::Own,
    }
}

/// The pool a mount of filesystem `kind` on `device` draws from. Only APFS volumes share their disk's bytes: two
/// partitions of another filesystem carry one disk number and each owns its own space (Codex on #6688).
pub(super) fn shared<'d>(kind: &[u8], device: &'d [u8]) -> Option<&'d [u8]> {
    if kind != b"apfs" {
        return None;
    }
    container(device)
}

/// `disk3` of `/dev/disk3s1s1`: the device's name up to its first slice. `None` for anything that is not a
/// numbered disk.
fn container(device: &[u8]) -> Option<&[u8]> {
    let name = device.strip_prefix(b"/dev/")?;
    let digits = name.strip_prefix(b"disk")?.iter().take_while(|byte| byte.is_ascii_digit()).count();
    (digits > 0).then(|| &name[..b"disk".len() + digits])
}
