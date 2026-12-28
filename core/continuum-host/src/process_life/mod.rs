//! Is this process still the one it was: a pid and the time it started, read alive, dead or unknown by one rule. The
//! process table answers first (it holds the start time), and the kernel ([`crate::process_presence`]) says what is gone.

/// What the process table lists for one pid, read alone: a liveness probe's first question.
/// Not listed is NOT absence; the probe asks the OS kernel for positive evidence next
/// ([`crate::process_presence`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listed {
    /// Listed and running; its start time, or 0 when the table cannot read it.
    Running { start_time: u64 },
    /// Listed as exited and only awaiting its reaper (a zombie): it holds its pid and start
    /// time, so read as running it would hold what it owns forever (card e4ef7780).
    Exited,
    /// The table does not list it.
    NotListed,
}

/// Read `pid` from the process table.
fn listed(pid: u32) -> Listed {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, System};
    let target = Pid::from_u32(pid);
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[target]), true, ProcessRefreshKind::nothing());
    match sys.process(target) {
        Some(p) if p.status() == ProcessStatus::Zombie => Listed::Exited,
        Some(p) => Listed::Running { start_time: p.start_time() },
        None => Listed::NotListed,
    }
}

/// Is this incarnation the process running now? THREE answers, not two (Codex on #4531): an OS
/// inspection that could not read the process is not proof that it died.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    /// A process with this pid exists and started at exactly this time.
    Alive,
    /// VERIFIED gone: no process has this pid, or one does and it started at a different
    /// (readable, nonzero) time, i.e. the pid was reused.
    Dead,
    /// The process table could not answer (a start time it cannot read, a legacy record with
    /// no start time). Held, never released.
    Unknown,
}

/// What the OS says about one pid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessProbe {
    /// A process with this pid exists; its start time, or 0 when it cannot be read.
    Present(u64),
    /// POSITIVELY absent: the kernel said no such process.
    Absent,
    /// The OS could not answer either way. Never read as absence (Codex on #4531).
    Unreadable,
}

/// Ask the OS about `pid`. The process table answers when it lists the pid. When it does not,
/// absence needs POSITIVE evidence from the kernel, and every other failure is `Unreadable`:
/// (`continuum_host::process_presence`, which holds each OS's read).
pub fn probe_process(pid: u32) -> ProcessProbe {
    if pid == 0 {
        return ProcessProbe::Absent;
    }
    probed(listed(pid), || crate::process_presence::kernel_says(pid))
}

/// What a process-table listing and the kernel's own answer make together. The table alone proves a running
/// process and its start time. Its "exited" does not prove a process holds nothing (on Linux it is the
/// thread-group leader's zombie row, shown while its other threads still run: Codex on #6562), so both that
/// and an unlisted pid are the kernel's to answer.
fn probed(listed: Listed, kernel_says: impl FnOnce() -> crate::process_presence::Presence) -> ProcessProbe {
    use crate::process_presence::Presence;
    match listed {
        Listed::Running { start_time } => ProcessProbe::Present(start_time),
        Listed::Exited | Listed::NotListed => match kernel_says() {
            // a process the kernel is still tearing down holds all it held, and its start time cannot be read
            Presence::Present | Presence::Exiting => ProcessProbe::Present(0),
            // exited and holding only its pid until its parent reaps it
            Presence::Unreaped | Presence::Absent => ProcessProbe::Absent,
            Presence::Unreadable => ProcessProbe::Unreadable,
        },
    }
}

/// The OS start time of `pid` (nonzero), or `None` when the process is absent or its start
/// time cannot be read. A binding is only recorded from a `Some`.
pub fn process_start_s(pid: u32) -> Option<u64> {
    match probe_process(pid) {
        ProcessProbe::Present(s) if s != 0 => Some(s),
        _ => None,
    }
}

/// One process by pid and OS start time (a reused pid is another process): the identity every
/// owner bound to a process is read alive or dead by, with ONE rule (an engine incarnation, a
/// handoff close, a learning residency's core; card 138a09e3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ProcessIncarnation {
    pub pid: u32,
    /// OS process start time, seconds since the Unix epoch; 0 when it was never read.
    pub started_s: u64,
}

impl ProcessIncarnation {
    /// The process `pid` as it runs now; `None` when its start time cannot be read, since an owner
    /// that can never be verified dead could never be released by its death.
    pub fn of(pid: u32) -> Option<Self> {
        process_start_s(pid).map(|started_s| Self { pid, started_s })
    }

    /// PURE but for `probe`: whether this process still runs. No start time is Unknown, never
    /// Dead; a readable different start time is a reused pid, so Dead; unreadable is not dead.
    pub fn liveness_with(&self, probe: impl Fn(u32) -> ProcessProbe) -> Liveness {
        if self.started_s == 0 {
            return Liveness::Unknown;
        }
        match probe(self.pid) {
            ProcessProbe::Absent => Liveness::Dead,
            ProcessProbe::Unreadable | ProcessProbe::Present(0) => Liveness::Unknown,
            ProcessProbe::Present(s) if s == self.started_s => Liveness::Alive,
            ProcessProbe::Present(_) => Liveness::Dead, // the pid was reused by a later process
        }
    }

    pub fn liveness(&self) -> Liveness {
        self.liveness_with(probe_process)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: custody released on the process table's word alone. A table that lists a process as
    // exited while the kernel is still tearing it down (or, on Linux, while its other threads run) must not free
    // its engine's residency: the memory is still held. Only the kernel holding nothing releases; a running
    // process keeps the start time that identifies it.
    #[test]
    fn a_listing_releases_custody_only_when_the_kernel_holds_nothing() {
        use crate::process_presence::Presence;
        let engine = ProcessIncarnation { pid: 7, started_s: 1_798_000_000 };
        let liveness = |listed: Listed, says: Presence| engine.liveness_with(|_| probed(listed, || says));
        assert_eq!(liveness(Listed::Running { start_time: 1_798_000_000 }, Presence::Absent), Liveness::Alive, "the table's running row is not second-guessed");
        for listed in [Listed::Exited, Listed::NotListed] {
            assert_eq!(liveness(listed, Presence::Exiting), Liveness::Unknown, "{listed:?}: held in exit");
            assert_eq!(liveness(listed, Presence::Present), Liveness::Unknown, "{listed:?}: present, start time unread");
            assert_eq!(liveness(listed, Presence::Unreadable), Liveness::Unknown, "{listed:?}: unanswered");
            assert_eq!(liveness(listed, Presence::Unreaped), Liveness::Dead, "{listed:?}: a zombie");
            assert_eq!(liveness(listed, Presence::Absent), Liveness::Dead, "{listed:?}: gone");
        }
    }
}
