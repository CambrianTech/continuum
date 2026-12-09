use std::os::unix::process::CommandExt;

use super::GroupEnd;

pub(super) fn own_group(command: &mut std::process::Command) {
    command.process_group(0);
}

pub(super) fn kill_group(child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    let Ok(group) = libc::pid_t::try_from(child.id()) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a pid past pid_t",
        ));
    };
    // SAFETY: killpg takes a process group id and a signal; no memory preconditions.
    if unsafe { libc::killpg(group, libc::SIGKILL) } == 0 {
        return Ok(GroupEnd::Killed);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ESRCH) => Ok(GroupEnd::NoneLeft),
        _ => Err(error),
    }
}

pub(super) fn stop_descendants(child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    kill_group(child)
}
