//! A mind's own record of her turns in tokens (IN-PROCESS-LEARNING.md, "A lesson is the tokens she lived").
//!
//! A lesson from her own work is the ids she was sent and the ids she wrote. They are hers, so they are kept here and
//! nowhere plain: a [`Book`] is one mind's files, a [`Chain`] is one stream's turns since a whole prompt, appended as they
//! end, and a [`Passage`] is the name of one turn in it. A lesson's row holds the passage; the ids are read back
//! through the book by whoever teaches it.
//!
//! ```text
//! <class>/<mind>/<stream>/<file>.ids    frame, frame, ...
//! frame = [generation][u64 first][u64 sent][u64 wrote][u64 held][u64 hers alone][u64 sealed length][sealed: sent then wrote, i32]
//! ```
//!
//! The header is which generation of hers it is, counts, and whether anything only she may keep was in view by then (PRIVACY-OF-THOUGHT 5): that is of the
//! chain and never of one turn, since a later prompt carries what an earlier one held. Such a turn is written and is not
//! read back for a lesson ([`BookError::HersAlone`]). A [`Keeper`] is who writes: a turn goes to its stream's chain, or ends it.
//!
//! The seal binds every one of them, with the stream, the file and the frame's place, so a
//! frame that was altered, moved or taken from another file does not open: nothing about her ids has to be written
//! beside a lesson to prove them, and a digest there would let a short private text be guessed.

mod book;
mod frame;
mod journal;
mod keeper;

pub use book::{Book, BookError, Chain, Kept, Origin, Passage, Turn};
pub use journal::{Arrived, Journal, Seals, Told};
pub use keeper::{Ended, Keeper, NotKept, Sent};
