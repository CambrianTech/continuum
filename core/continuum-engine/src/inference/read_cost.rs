//! WHAT A READ AND A WRITE COST ON THE SERVED ENGINE: the lane's own measurement, published.
//!
//! The lane's history (continuum-sage `LaneHistory`) keeps what a token costs to read at each depth
//! (`DepthBands`) and what one costs to write, from every step the Core takes. A caller that cuts a long read
//! into parts (a dream consolidation, card f1033f18) needs both: a part pays its read at its depth and its answer
//! written. The engine's thread publishes them here as one latest-wins value when a prefill lands and when a turn
//! ends, never per step, and a reader borrows it: no request to the lane and nothing awaited.
//!
//! `None` until a prefill step was measured in this incarnation, and again after a restart. It names the model it
//! was measured for, and a caller asking for another model reads `None`: a cost is never lent across models.

use std::sync::Arc;
use std::time::Duration;

/// The served engine's measured cost of reading and of writing.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadCost {
    /// The model it was measured for.
    pub model: Arc<str>,
    /// What a read costs by depth.
    pub read: continuum_sage::decide::DepthCost,
    /// What this Core takes to write a token: `None` before a decode step was measured.
    pub write: Option<Duration>,
}

/// The engine thread's end of the published value: built once when said, shared by every reader.
pub type Said = tokio::sync::watch::Sender<Option<Arc<ReadCost>>>;
/// A reader's end, shared: readers only borrow the latest value, so one receiver serves them all.
pub type Heard = Arc<tokio::sync::watch::Receiver<Option<Arc<ReadCost>>>>;

/// What the engine serving this node measured for `model`: `None` when no in-process engine serves, when it has
/// measured nothing yet, or when what it measured is another model's.
pub fn measured(model: &str) -> Option<Arc<ReadCost>> {
    crate::inference::in_process_engine::node_engine()?.read_cost().filter(|cost| &*cost.model == model)
}
