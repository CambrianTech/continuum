//! A child process that owns its fate by name, not by the group it was born into (card 59052747).
//! Unix: the child leads its own process group, so a signal aimed at the parent's group (the stop
//! rail's `kill(-core_pid, SIGTERM)`, launchd reaping a job's group on exit) does not reach it.
//! Windows has no such group here; the lane registry and the ownership sweep decide its fate there.
//! Moved from the engine launcher's `#[cfg(unix)]` for `os_branches_in_logic`.

#[cfg_attr(unix, path = "unix.rs")]
#[cfg_attr(windows, path = "windows.rs")]
mod os;

/// Make the child spawned by `command` its own process group where the OS has them.
pub fn own_group(command: &mut tokio::process::Command) {
    os::own_group(command.as_std_mut())
}

/// The same, for a blocking spawn (`std::process::Command`).
pub fn own_group_std(command: &mut std::process::Command) {
    os::own_group(command)
}

/// How ending a child's group went.
#[derive(Debug)]
pub enum GroupEnd {
    /// Its group was killed (Unix), or the child itself where the OS has no group (Windows).
    Killed,
    /// Nothing of its group was left to kill.
    NoneLeft,
}

/// Kill everything `child` started: its process group where the OS has them (the child must lead one,
/// [`own_group_std`]), else the child alone.
pub fn kill_group(child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    os::kill_group(child)
}

/// After `child` exited, stop whatever it left running in its group. `Ok(NoneLeft)` where the OS has no
/// group to reach (Windows: a descendant there is out of reach, and a probe must not fork).
pub fn stop_descendants(child: &mut std::process::Child) -> std::io::Result<GroupEnd> {
    os::stop_descendants(child)
}
