//! What a holder of bytes on a drive declares to relief (UNIFIED-PAGING.md, "Drives are cache levels: every file is a
//! block"). A holder lists what it stores, each entry with its remake, and releases one named entry when relief asks.
//! It never decides when, how much or what goes first: relief ranks every entry on a pressured volume, over every
//! holder at once, by the worth each entry's own facts give (`continuum_blocks::life::worth_of`).
//!
//! It replaces `ResourcePool::evict_at_least` on disk: there each pool decided alone, in an order relief could not see.
//! On the M5 (2026-12-11) relief sat 5 to 14 minutes in each of four airc drains that freed nothing, while 53 pools
//! behind them were never asked, and 9,100 acts failed.

use std::path::PathBuf;

use continuum_blocks::life::{NextRead, Remake};

/// One thing a holder keeps on a drive.
#[derive(Debug, Clone, PartialEq)]
pub struct Stored {
    /// The holder's own name for it, handed back in [`Holder::release`].
    pub key: String,
    /// Where it lives: relief asks only for entries on the pressured volume.
    pub path: PathBuf,
    pub bytes: u64,
    pub remake: Remake,
    /// When it will next be read, in seconds since the epoch (the frames relief ranks disk entries in).
    pub next: NextRead,
    /// Why it cannot go now, when it cannot: a lock held, a process running from it, a writer active in it.
    pub pinned: Option<Pinned>,
}

/// Why an entry stays where it is now. It ends on its own (the build exits, the writer finishes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pinned {
    /// A build holds its lock.
    Locked,
    /// A process is running from it.
    Running { pid: u32 },
    /// A writer is active in it (a citizen's hands, a checkout's live session).
    Writing,
    /// Something serving reads it now (a loaded model, the newest log history a deploy compares against).
    Reading,
}

/// Why a drop relief asked for did not free the entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kept {
    /// It was pinned by the time relief asked.
    Pinned(Pinned),
    /// The holder no longer has it (already gone: nothing to free).
    Gone,
    /// It is no longer what `stored` listed: another generation, owner or remake (an adoption, a new write). Relief
    /// ranks it again from the holder's next list.
    Changed,
    /// The OS refused the removal.
    Refused(std::io::ErrorKind),
}

/// A holder of bytes on a drive.
pub trait Holder: Send + Sync {
    /// Its name in relief's receipts.
    fn name(&self) -> &str;
    /// Everything it keeps now. Answered from what it already knows, never by waiting on another process. An entry
    /// whose provenance it cannot show (where it came from, whether it is pushed) is [`Remake::Only`].
    fn stored(&self) -> Vec<Stored>;
    /// Remove one entry `stored` listed, and say how many bytes left the drive: only bytes confirmed gone, never the
    /// listed size. Its pin, identity and remake are checked again here, at the release, since another reader, a write
    /// or an adoption can change them after `stored` (Codex, 2026-12-11).
    fn release(&self, key: &str) -> Result<u64, Kept>;
}
