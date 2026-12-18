//! A mind's slack: what the lane orders minds by and readiness prepares toward. It lives with the decisions that read
//! it, below readiness, so readiness depends on decide and never the other way.

use std::time::Duration;

/// How long until stepping her later would carry her past her need's bound, or that her need has none. Ordered most
/// pressed first: every bounded wait before any unbounded one, so no "longest" duration stands for "no bound".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Slack {
    Within(Duration),
    Unbounded,
}

impl Slack {
    /// Her slack when her need has a bound.
    #[must_use]
    pub fn bounded(self) -> Option<Duration> {
        match self {
            Self::Within(left) => Some(left),
            Self::Unbounded => None,
        }
    }
}
