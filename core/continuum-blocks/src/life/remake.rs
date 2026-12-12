//! What bringing a block back costs once it has left every tier (UNIFIED-PAGING.md, "Drives are cache levels"). A
//! writer declares it; the controller reads it. Only a block that can come back leaves the bottom tier: her only copy
//! is demoted to the coldest volume and never dropped (Joel, 2026-12-11: "Everything that gains in disk space must
//! also lose or drain").

use std::time::Duration;

/// How a block comes back after it is gone from every tier, and what that takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Remake {
    /// It is fetched again from where it came from (a catalog model, a pushed and verified commit, a crate).
    Fetch(Duration),
    /// It is made again here from what is kept (a build cache, a derived index).
    Rebuild(Duration),
    /// A record of what happened (a rotated log, a spilled tool output past its turn). Nothing makes it again and
    /// nothing needs it to work: it goes, oldest first, before anything that costs time to bring back.
    Record,
    /// Nothing can make it again: her only copy. It moves down to the coldest volume and is never dropped.
    Only,
}

impl Remake {
    /// What making it again costs, when it can be made again at all.
    pub fn cost(self) -> Option<Duration> {
        match self {
            Remake::Fetch(cost) | Remake::Rebuild(cost) => Some(cost),
            Remake::Record => Some(Duration::ZERO),
            Remake::Only => None,
        }
    }
}
