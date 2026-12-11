//! A block's life (UNIFIED-PAGING.md, "Every block carries its life"): the forms it holds, how each is read, what
//! making each has cost, and the recent states it passed through, kept in the block itself so the controller and any
//! learner read it from the block and nothing outside keeps a table about it (Joel, 2026-12-02: "easy to learn from if
//! the encapsulated object maintains what it is and from where"; 2026-12-05: "nothing can ever be done twice or thrown
//! away when it's needed"). A consumer names only its forms ([`Form`]); reads, history and worth come with the block.

mod history;
mod reads;
mod remake;
mod worth;

use std::fmt::Debug;
use std::hash::Hash;

pub use history::{Cost, Entry, History};
pub use reads::{Reads, Usage};
pub use remake::Remake;
pub use worth::{of as worth_of, NextRead, Worth};

/// The forms a consumer's block can hold: its own enum (context: bytes, tokens, embedding; her KV: rows and the
/// device's view of them). `ALL` lists every form once, and `slot` is its index there.
pub trait Form: Copy + Eq + Hash + Debug + Send + Sync + 'static {
    const ALL: &'static [Self];
    fn slot(self) -> usize;
}

/// What happened to a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change<F> {
    /// It was born: its cache now holds it.
    Born,
    /// A form was read in a frame.
    Read(F),
    /// Something now expects to read a form (its earliest expected frame is in the block's usage).
    Expected(F),
    /// A form was made (its first read, or the first read after its encoder changed).
    Made(F),
    /// Its last holder let it go.
    Died,
}
