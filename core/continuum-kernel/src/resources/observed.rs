//! When a physical reading was taken. The ledger orders physical samples by the moment the probe
//! that produced them STARTED, never by when the daemon happened to read a cached value: a monitor
//! that probes on its own tick hands back the same frame however many times it is asked (Codex on
//! #6124). A lease declared landed stops being owed only once a reading observed after the
//! declaration is accepted.

use std::sync::OnceLock;
use std::time::Instant;

/// A monotonic observation instant: nanoseconds since this process first asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Observed(u64);

static ORIGIN: OnceLock<Instant> = OnceLock::new();

impl Observed {
    /// Now, on the process's monotonic clock.
    pub fn now() -> Self {
        let elapsed = ORIGIN.get_or_init(Instant::now).elapsed();
        // 584 years of uptime saturates at the last representable instant: later is still never earlier
        Self(
            elapsed
                .as_secs()
                .saturating_mul(1_000_000_000)
                .saturating_add(u64::from(elapsed.subsec_nanos())),
        )
    }

    /// Before every reading: what a source with no reading yet reports, so it never clears a landing.
    pub const NEVER: Self = Self(0);

    pub fn from_nanos(nanos: u64) -> Self {
        Self(nanos)
    }

    pub fn nanos(self) -> u64 {
        self.0
    }
}

/// A source's physical use, what THIS process holds of it from the same observation, and when that
/// observation began (one sample epoch per place: Codex on step 1 part 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalSample {
    pub used: u64,
    /// This process's own bytes on the place, measured in the same probe tick as `used`.
    pub ours: Reading,
    pub observed: Observed,
}

/// A measurement that may not have been taken: never a number standing in for "unknown" (step 1 part 3,
/// card c964c4c3). A probe that could not read a term says so, and the account reports it as such.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    Measured(u64),
    Unavailable,
}

impl From<Option<u64>> for Reading {
    fn from(bytes: Option<u64>) -> Self {
        match bytes {
            Some(bytes) => Self::Measured(bytes),
            None => Self::Unavailable,
        }
    }
}
