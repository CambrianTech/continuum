//! The frame (ONE-FRAME-ONE-MEMORY.md, cutover step 3): one dispatch built as a draw list of entries, each a
//! [`units::Units`] leaf, the lead mind's first and other minds' decode rows composed beside it. The lane chooses who
//! leads; the frame chooses each entry's unit within its grant; the device charges the composed dispatch; the frame
//! publishes its receipts in order.

pub mod device;
pub mod leaves;
pub mod receipt;
pub mod units;

pub use leaves::{DecodeRows, PrefillChunk};
pub use receipt::{Entry, Kind, Receipt, FRAMES};
pub use units::{Broken, Cost, Did, Grant, Lever, Tail, Units};

#[cfg(test)]
mod tests;
