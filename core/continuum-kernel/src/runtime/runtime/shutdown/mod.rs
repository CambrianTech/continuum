//! A node's shutdown (card db28fd39): what a stop says it did, the one operation that runs it, the
//! signal path into it, and how a stop no caller ended ends itself.

use super::*;

mod operation;
pub use operation::*;
mod receipt;
pub use receipt::*;
mod signal;
pub use signal::*;
mod unanswered;
pub use unanswered::*;
