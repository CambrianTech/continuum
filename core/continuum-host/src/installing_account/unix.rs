pub(super) fn is_superuser() -> bool {
    // SAFETY: getuid has no preconditions and cannot fail.
    unsafe { libc::getuid() == 0 }
}

pub(super) fn login_name() -> Result<String, super::NoLoginName> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    // SAFETY: getpwuid returns NULL or a pointer to a static record valid until the next getpw* call on this thread;
    // its name is copied out before anything else runs here.
    let entry = unsafe { libc::getpwuid(uid) };
    if entry.is_null() {
        return Err(super::NoLoginName::NotInDatabase { uid });
    }
    // SAFETY: a non-NULL record's pw_name is a NUL-terminated string.
    let name = unsafe { std::ffi::CStr::from_ptr((*entry).pw_name) };
    name.to_str()
        .map(str::to_owned)
        .map_err(|_| super::NoLoginName::NotUtf8 { uid })
}
