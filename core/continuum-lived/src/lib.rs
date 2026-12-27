//! A mind's own record of her turns in tokens (IN-PROCESS-LEARNING.md, "A lesson is the tokens she lived").
//!
//! A lesson from her own work is the ids she was sent and the ids she wrote. They are hers, so they are kept here and
//! nowhere plain: a [`Book`] is one mind's files, a [`Chain`] is one stream's turns since a whole prompt, appended as they
//! end, and a [`Passage`] is the name of one turn in it. A lesson's row holds the passage; the ids are read back
//! through the book by whoever teaches it.
//!
//! ```text
//! <class>/<mind>/<stream>/<file>.ids    frame, frame, ...
//! frame = [u64 first][u64 sent][u64 wrote][u64 held][u64 sealed length][sealed: sent then wrote, i32]
//! ```
//!
//! The header is counts alone. The seal binds every one of them, with the stream, the file and the frame's place, so a
//! frame that was altered, moved or taken from another file does not open: nothing about her ids has to be written
//! beside a lesson to prove them, and a digest there would let a short private text be guessed.

mod book;
mod frame;

pub use book::{Book, BookError, Chain, Kept, Passage, Turn};
