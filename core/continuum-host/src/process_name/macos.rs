/// `pid`'s executable path from the kernel (`proc_pidpath`).
pub(super) fn name_of(pid: u32) -> Option<String> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: proc_pidpath writes at most `path.len()` bytes into the buffer it is given.
    let n = unsafe {
        libc::proc_pidpath(
            libc::c_int::try_from(pid).ok()?,
            path.as_mut_ptr().cast(),
            path.len() as u32,
        )
    };
    let written = usize::try_from(n).ok().filter(|n| *n > 0)?;
    Some(String::from_utf8_lossy(&path[..written]).into_owned())
}

/// `pid`'s argv from the kernel (`KERN_PROCARGS2`).
pub(super) fn args_of(pid: u32) -> Option<Vec<String>> {
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROCARGS2,
        libc::c_int::try_from(pid).ok()?,
    ];
    let mut size: libc::size_t = 0;
    // SAFETY: a size query (null buffer) on a valid mib.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let mut buf = vec![0u8; size];
    // SAFETY: the buffer is `size` writable bytes, as the query returned.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    buf.truncate(size);
    procargs2(&buf)
}

/// PURE: the argv inside a `KERN_PROCARGS2` buffer: an i32 argc, the exec path, NUL padding, then
/// argc NUL-terminated args.
fn procargs2(buf: &[u8]) -> Option<Vec<String>> {
    let argc = usize::try_from(i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?)).ok()?;
    let mut rest = buf.get(4..)?;
    // Skip the exec path and the NUL padding after it.
    let path_end = rest.iter().position(|b| *b == 0)?;
    rest = &rest[path_end..];
    let first = rest.iter().position(|b| *b != 0)?;
    rest = &rest[first..];
    let args: Vec<String> = rest
        .split(|b| *b == 0)
        .take(argc)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    (args.len() == argc).then_some(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the exec path or the environment read as argv, or a short buffer read as an argv.
    #[test]
    fn procargs2_yields_exactly_the_argv() {
        let mut buf = 2i32.to_ne_bytes().to_vec();
        buf.extend_from_slice(b"/bin/llama-server\0\0\0-m\0/w/a.gguf\0ENV=1\0");
        assert_eq!(
            procargs2(&buf),
            Some(vec!["-m".to_owned(), "/w/a.gguf".to_owned()])
        );
        assert_eq!(procargs2(&buf[..2]), None, "a buffer too short for argc");
    }
}
