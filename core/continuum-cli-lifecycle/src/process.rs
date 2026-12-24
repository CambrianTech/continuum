//! The one launch policy for a child process the user never sees.
//!
//! Every background launch (a probe of `nvidia-smi` or `vulkaninfo`, the deploy tracker's
//! git and gh calls, an installer step, airc's autostart) is built here, so on Windows none
//! of them flashes a console window from a hidden service or the deploy consumer. Joel
//! asked for ONE launch policy; three hand-set flags had already drifted apart.

/// A command that never opens a console window on Windows, with stdin closed. A no-op
/// beyond stdin elsewhere.
pub fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    #[allow(unused_mut)]
    let mut command = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.stdin(std::process::Stdio::null());
    command
}

/// What the kernel holds of a pid that is not gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Held {
    /// A process, not exiting.
    Running,
    /// A process the kernel is still tearing down: it holds its memory, its devices and the store's lock, no
    /// signal reaches it, and it ends by itself or with the machine (the M5, 2026-12-24).
    Exiting,
    /// The kernel would not say. Never proof of absence.
    Unreadable,
}

/// What the kernel holds of `pid`, or `None` when it holds nothing: no such process, or one that exited and
/// waits for its reaper. The ONE liveness read, shared by the deploy claim, every stop, reboot and launch wait,
/// the launch guard and the core's lane reaping. Pid 0 is never a process.
pub fn held(pid: u32) -> Option<Held> {
    use continuum_host::process_presence::{kernel_says, Presence};
    match kernel_says(pid) {
        _ if pid == 0 => None,
        Presence::Present => Some(Held::Running),
        Presence::Exiting => Some(Held::Exiting),
        Presence::Unreadable => Some(Held::Unreadable),
        Presence::Unreaped | Presence::Absent => None,
    }
}

/// False only when the kernel holds nothing of `pid` ([`held`]). A process the kernel is still tearing down is
/// alive here, so nothing that waits for a core to be gone goes on while its memory and locks are held.
pub fn is_alive(pid: u32) -> bool {
    held(pid).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the one liveness check lying either way. This process is alive; pid 0 is never alive
    // (it is not a process: signalling it hits the caller's group, and a kernel that answers for it must not
    // make it one); a pid no process holds is not alive.
    #[test]
    fn liveness_is_what_the_kernel_holds() {
        assert!(is_alive(std::process::id()));
        assert!(!is_alive(0));
        assert!(!is_alive(u32::MAX >> 2));
        assert_eq!(held(std::process::id()), Some(Held::Running));
    }
}
