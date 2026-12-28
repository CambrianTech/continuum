//! The window a request is priced against, and the engine process it was granted on.

use continuum_host::process_life::{process_start_s, Liveness, ProcessIncarnation, ProcessProbe};
use serde::{Deserialize, Serialize};

/// One engine process: its pid, its OS start time, and the port it serves. A binding is only
/// ever recorded with a NONZERO start time; `started_s == 0` (a lane record from before the
/// field) cannot be verified either way and reads as [`Liveness::Unknown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EngineIncarnation {
    pub pid: u32,
    /// OS process start time, seconds since the Unix epoch (sysinfo's `start_time`).
    pub started_s: u64,
    pub port: u16,
}

/// One publication of one mind's grant: monotonic and never reused in this process. A grant that
/// moves, or a new engine incarnation, takes a new revision, so a lease priced at an old one fails
/// even when the size came back (shrink then regrow to the same size is the ABA case a size compare
/// would miss).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GrantRevision(u64);

impl GrantRevision {
    /// A test's revision literal (production revisions are only issued at a publish).
    #[cfg(any(test, feature = "test-fixtures"))]
    pub const fn test(n: u64) -> Self {
        Self(n)
    }

    /// The next revision this process has never issued.
    pub fn issue() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// The grant owner that issued a revision: one per process (the serving daemon's grant table), so
/// a revision from another owner (another core on the grid, a restarted one) is never this one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GrantOwner(uuid::Uuid);

impl GrantOwner {
    /// The owner's id on a wire (a residency or grant registered with an engine names it).
    pub fn id(&self) -> uuid::Uuid {
        self.0
    }

    /// A test's other owner: production has one per process.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub const fn test(id: uuid::Uuid) -> Self {
        Self(id)
    }

    /// This process's grant owner.
    pub fn this_process() -> Self {
        static OWNER: std::sync::OnceLock<GrantOwner> = std::sync::OnceLock::new();
        *OWNER.get_or_init(|| GrantOwner(uuid::Uuid::new_v4()))
    }
}

/// What a request is priced against: her grant's size and its IDENTITY, the revision that
/// published it on which engine incarnation by which owner. A reserve compares the identity,
/// never the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantLease {
    pub tokens: u32,
    pub revision: GrantRevision,
    /// The engine incarnation the grant is on (pid, OS start time, port: a restarted pid is another).
    pub engine: Option<EngineIncarnation>,
    pub owner: GrantOwner,
}

impl GrantLease {
    /// The same publication of the same grant: revision, incarnation and owner.
    pub fn same_identity(&self, other: &GrantLease) -> bool {
        (self.revision, self.engine, self.owner) == (other.revision, other.engine, other.owner)
    }
}

impl EngineIncarnation {
    /// The incarnation of the process `pid` serving `port` right now, only when its start time
    /// is readable (a binding without one could never be verified or released).
    pub fn of(pid: u32, port: u16) -> Option<Self> {
        process_start_s(pid).map(|started_s| Self {
            pid,
            started_s,
            port,
        })
    }

    /// The engine's process, read by the one liveness rule.
    pub fn process(&self) -> ProcessIncarnation {
        ProcessIncarnation { pid: self.pid, started_s: self.started_s }
    }

    pub fn liveness_with(&self, probe: impl Fn(u32) -> ProcessProbe) -> Liveness {
        self.process().liveness_with(probe)
    }

    pub fn liveness(&self) -> Liveness {
        self.process().liveness()
    }

    /// The root url every in-process client addresses this engine by.
    pub fn root_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}
