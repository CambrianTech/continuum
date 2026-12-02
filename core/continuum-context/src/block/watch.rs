//! The cache a block lives in, bound to it (Joel, 2026-12-02: "The object can give the prefetcher what it's using and
//! a callback to notify the encapsulated objects state. Just bound together and so there's no disagreement"). The
//! block tells its cache each change of its state, handing it the block itself; the cache keeps no copy of that state,
//! reads it from the block when it decides, and prefetches by calling the block's own accessors, which changes the
//! same state. There is one state and nothing to disagree with.

use std::sync::Weak;

use super::{FormKind, MemoryBlock};

/// What changed in a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// The block was born: the cache now holds it.
    Born,
    /// A form was read in a frame.
    Read(FormKind),
    /// Something now expects to read a form (its earliest expected frame is in the block's usage).
    Expected(FormKind),
    /// A form was made (its first read, or the first read after its encoder changed).
    Made(FormKind),
    /// Its last holder let it go: the handle no longer upgrades, and the cache drops it (matched by `Weak::ptr_eq`).
    Died,
}

/// The cache a block is bound to.
pub trait Watch: Send + Sync {
    fn changed(&self, block: Weak<MemoryBlock>, change: Change);
}
