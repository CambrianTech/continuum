//! What the OS kernel holds of a pid: the one question a liveness decision needs POSITIVE evidence for before it
//! may call a process gone, and the one place that tells a process the kernel is still tearing down from one
//! that has left. What differs by OS is the read: macOS its process table row (`sysctl kern.proc.pid`), Linux
//! `/proc/<pid>/stat`, Windows a query handle.
//!
//! The M5 on 2026-12-24: its core sat in exit inside the kernel for 7.7 h, holding its memory, the GPU and the
//! store's lock, unreachable by any signal. `kill(pid, 0)` plus `proc_pidinfo`, the read this replaces, answers
//! for such a process exactly as for a zombie, so it was called gone.

#[cfg_attr(target_os = "macos", path = "macos.rs")]
#[cfg_attr(target_os = "linux", path = "linux.rs")]
#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux", windows)), path = "other.rs")]
mod os;

/// What the kernel answered about one pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    /// The kernel knows a process with this pid (possibly another user's), and it has not begun to exit.
    Present,
    /// The process has begun to exit and the kernel has not finished with it: it still holds its memory, its
    /// devices and its file locks, and no signal reaches it. Not gone. Its exit event ends this.
    Exiting,
    /// The process has exited and holds nothing but its pid, until its parent reaps it.
    Unreaped,
    /// POSITIVELY absent: the kernel said no such process.
    Absent,
    /// The kernel could not answer either way. Never read as absence: on an OS this crate has no read for, every
    /// pid is this, and whoever waits on one being gone waits until someone who can tell says so.
    Unreadable,
}

/// Ask the kernel about `pid`.
pub fn kernel_says(pid: u32) -> Presence {
    os::kernel_says(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a probe that reads its own running process as gone, or a never-used pid
    // as present, would release a live owner's resources or hold a dead one's forever.
    #[test]
    fn the_kernel_knows_this_process_and_not_an_unused_pid() {
        assert_eq!(kernel_says(std::process::id()), Presence::Present, "this process runs");
        assert_eq!(kernel_says(u32::MAX >> 2), Presence::Absent, "no process has this pid");
    }

    // what this catches (card e4ef7780, and the M5 on 2026-12-24): an exited child read as running, which held
    // its engine's residency forever; and one read as absent before its parent reaped it, which is how a process
    // the kernel was still tearing down was called gone. From its exit event to its reap a child is exiting or
    // unreaped, never present and never absent; after the reap it is absent.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn a_child_is_present_until_it_exits_then_held_until_reaped_then_absent() {
        use std::io::Write;
        struct Reaped(std::process::Child);
        impl Drop for Reaped {
            fn drop(&mut self) {
                let _ = self.0.kill(); // best effort: an exited child refuses the kill
                let _ = self.0.wait(); // the reap; nothing to report from a drop
            }
        }
        let mut child = Reaped(
            std::process::Command::new("sh")
                .args(["-c", "read line"])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .expect("test: sh spawns"),
        );
        let pid = child.0.id();
        assert_eq!(kernel_says(pid), Presence::Present, "a running child");
        child.0.stdin.take().expect("test: piped stdin").write_all(b"done\n").expect("test: write");
        assert_eq!(crate::process_exit::exited(pid).await, crate::process_exit::ExitObserved::Exited);
        let held = kernel_says(pid);
        assert!(matches!(held, Presence::Exiting | Presence::Unreaped), "exited and not reaped read as {held:?}");
        child.0.wait().expect("test: the child is reaped");
        assert_eq!(kernel_says(pid), Presence::Absent, "a reaped child");
    }

    // what this catches: the order of the two facts in a process-table row. A zombie keeps its exiting flag
    // (measured on the M5 2026-12-24: stat 5 with P_WEXIT), so reading the flag first would call a process that
    // holds nothing one that still holds everything, and a launcher would wait on a parent's reap.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_row_is_a_zombie_before_it_is_exiting() {
        struct Row {
            stat: u32,
            flag: libc::c_int,
        }
        const EXITING: libc::c_int = 0x2000;
        for (row, says) in [
            (Row { stat: 2, flag: 0x4004 }, Presence::Present),
            (Row { stat: 2, flag: 0x4004 | EXITING }, Presence::Exiting),
            (Row { stat: 5, flag: EXITING }, Presence::Unreaped),
            (Row { stat: 5, flag: 0 }, Presence::Unreaped),
            (Row { stat: 4, flag: 0 }, Presence::Present), // stopped by a signal: still a process
        ] {
            assert_eq!(os::row(row.stat, row.flag), says, "stat {} flag {:#x}", row.stat, row.flag);
        }
    }

    // what this catches: a stat line split on its first space or parenthesis. The command name is whatever the
    // process chose and may hold both, which shifts every field after it; then a running process reads as a
    // zombie or the reverse.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stat_line_is_read_after_its_command_name() {
        // after the name: state ppid pgrp session tty tpgid flags, ten counters and priorities, then threads
        const REST: &str = "0 0 0 0 0 0 0 0 20 0";
        for (head, threads, says) in [
            ("42 (core) S 1 42 42 0 -1 4194304", 9, Some(Presence::Present)),
            ("42 (a) b) Z) R 1 42 42 0 -1 4194304", 1, Some(Presence::Present)),
            ("42 (core) Z 1 42 42 0 -1 4194308", 1, Some(Presence::Unreaped)),
            ("42 (core) Z 1 42 42 0 -1 4194308", 3, Some(Presence::Exiting)), // the leader ended, its threads run
            ("42 (core) D 1 42 42 0 -1 4194308", 9, Some(Presence::Exiting)),
            ("42 (core) S 1 42", 1, None),
            ("", 1, None),
        ] {
            let line = if says.is_some() { format!("{head} {REST} {threads} 0") } else { head.to_owned() };
            assert_eq!(os::row(&line), says, "{line}");
        }
    }
}
