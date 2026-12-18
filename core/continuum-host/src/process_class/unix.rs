pub(super) fn below_the_foreground(pid: u32) -> std::io::Result<()> {
    // SAFETY: setpriority reads its arguments only; `pid` is a child this process just spawned.
    match unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, libc::PRIO_MAX) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}
