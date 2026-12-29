//! Which opening of a block a reader is, and what its close ends.

use std::sync::atomic::{AtomicU64, Ordering};

/// Process-local identity of one opened block: a [`Reader`](crate::Reader) or a [`VoiceReader`](crate::voice::VoiceReader),
/// every clone of it and every lease it gives. It is the one identity of the track that reads the block: what the track opens beside it (its luma
/// ring) is opened by it, and its close names it. A reconnect can reuse every field of a wire binding (source,
/// generation), and a track's close can arrive after its replacement opened, so a holder of the publication's
/// frames ends only what is of the opening that closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Opening(u64);

impl Opening {
    pub(crate) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// What the close of this opening does to a holder that shows `shown` of the same publication. The one rule
    /// every holder closes by: only what is of the opening that closed is ended.
    pub fn closes(self, shown: Option<Opening>) -> Close {
        match shown {
            None => Close::Unshown,
            Some(shown) if shown == self => Close::Ended,
            Some(_) => Close::Stale,
        }
    }
}

/// The number a probe prints for an opening.
impl From<Opening> for u64 {
    fn from(opening: Opening) -> Self {
        opening.0
    }
}

/// What a close did to a holder of a publication's frames. Ordered so that the greatest of several holders'
/// outcomes is the one to report: a close that was stale for any of them arrived late.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Close {
    /// The holder showed nothing of the publication.
    Unshown,
    /// The holder showed the opening that closed, and shows nothing of the publication now.
    Ended,
    /// The holder shows another opening: the close is of one the publication no longer shows there (a replaced
    /// forwarder's or an old connection's, arriving after its replacement). Nothing was ended.
    Stale,
}
