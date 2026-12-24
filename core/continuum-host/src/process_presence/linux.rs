use super::Presence;

/// `PF_EXITING` (linux/sched.h): the task is being torn down.
const EXITING: u64 = 0x4;

/// What one `/proc/<pid>/stat` line says: its state letter and flags, the first and seventh fields after the
/// command name, which is in parentheses and may itself hold spaces and parentheses. `None` for a line that is
/// not that shape.
pub(super) fn row(stat: &str) -> Option<Presence> {
    let (_, after) = stat.rsplit_once(')')?;
    let mut fields = after.split_ascii_whitespace();
    let state = fields.next()?;
    let flags: u64 = fields.nth(5)?.parse().ok()?;
    Some(match (state, flags & EXITING != 0) {
        ("Z" | "X" | "x", _) => Presence::Unreaped,
        (_, true) => Presence::Exiting,
        (_, false) => Presence::Present,
    })
}

/// What `kill(pid, 0)` proves when /proc showed no row: a mount that hides other users' processes shows none
/// for a live one.
fn unlisted(pid: u32) -> Presence {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return Presence::Absent; // no pid is this large
    };
    // SAFETY: signal 0 performs only the existence and permission check; nothing is sent.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return Presence::Unreadable; // it exists and /proc would not say what it is doing
    }
    match std::io::Error::last_os_error().raw_os_error() {
        Some(libc::ESRCH) => Presence::Absent,
        Some(libc::EPERM) => Presence::Present, // another user's process
        _ => Presence::Unreadable,
    }
}

pub(super) fn kernel_says(pid: u32) -> Presence {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => row(&stat).unwrap_or(Presence::Unreadable),
        // the row went away between the open and the read: the process was reaped
        Err(gone) if gone.raw_os_error() == Some(libc::ESRCH) => Presence::Absent,
        Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => unlisted(pid),
        Err(_) => Presence::Unreadable,
    }
}
