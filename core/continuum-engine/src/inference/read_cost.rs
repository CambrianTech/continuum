//! WHAT A READ AND A WRITE COST ON THE SERVED ENGINE: the lane's own measurement, published.
//!
//! The lane's history (continuum-sage `LaneHistory`) keeps what a token costs to read at each depth
//! (`DepthBands`) and what one costs to write, from every step the Core takes. A caller that cuts a long read
//! into parts (a dream consolidation, card f1033f18) needs both: a part pays its read at its depth and its answer
//! written. The engine's thread publishes them here as one latest-wins value when a prefill lands and when a turn
//! ends, never per step, and a reader borrows it: no request to the lane and nothing awaited.
//!
//! The read half is `None` until a prefill step was measured in this incarnation, and again after a restart. The
//! write half is the lane's saved decode mean, so it can be present from the first publish after a restart. The
//! engine thread knows its model only as a file; the in-process engine knows the catalog id it serves, so the
//! question is asked by that id there, and a caller asking for another model reads `None`: a cost is never lent
//! across models.

use std::sync::Arc;
use std::time::Duration;

/// The served engine's measured cost of reading and of writing.
#[derive(Debug, Clone, PartialEq)]
pub struct ReadCost {
    /// What a read costs by depth.
    pub read: continuum_sage::decide::DepthCost,
    /// What this Core takes to write a token: `None` before a decode step was measured.
    pub write: Option<Duration>,
}

/// The engine thread's end of the published value: built once when said, shared by every reader.
pub type Said = tokio::sync::watch::Sender<Option<Arc<ReadCost>>>;
/// A reader's end, shared: readers only borrow the latest value, so one receiver serves them all.
pub type Heard = Arc<tokio::sync::watch::Receiver<Option<Arc<ReadCost>>>>;

/// The engine that serves, as a reader of its cost needs it: the catalog id it serves and what it says.
pub(crate) struct Served<'a> {
    pub(crate) model: &'a str,
    pub(crate) said: &'a Heard,
}

impl Served<'_> {
    /// Its latest cost, for a caller who will ask `model`: `None` when it serves another, or has said nothing.
    pub(crate) fn cost_for(&self, model: &str) -> Option<Arc<ReadCost>> {
        if !self.is(model) {
            return None;
        }
        self.said.borrow().as_ref().map(Arc::clone)
    }

    /// Whether a caller who will ask `model` is asking this engine: the one comparison of the two ids.
    pub(crate) fn is(&self, model: &str) -> bool {
        self.model == model
    }
}

/// Whether this node's own engine serves `model`, by the id serving knows it by: the reads of a caller asking it
/// run here and are measured here, now or once something has been read. `false` when no in-process engine serves
/// or it serves another model: that caller's reads are another engine's, which this node cannot price.
pub fn serves(model: &str) -> bool {
    crate::inference::in_process_engine::node_engine().is_some_and(|engine| engine.serves(model))
}

/// What the engine serving this node measured for `model`, by the id serving knows it by (`active_model`): `None`
/// when no in-process engine serves, when it has measured nothing yet, or when it serves another model.
pub fn measured(model: &str) -> Option<Arc<ReadCost>> {
    crate::inference::in_process_engine::node_engine()?.read_cost(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cost_is_read_by_the_served_catalog_id_and_by_no_other_name() {
        // what this catches: Cormac's review of #6738: the value named the model by its GGUF path, a caller asks by
        // the catalog id, the two are never equal, and every read was None while the probe said it was published
        let (say, heard) = tokio::sync::watch::channel(None);
        let heard: Heard = Arc::new(heard);
        let served = Served { model: "ggml-org/Qwen4-35B-A3B-GGUF", said: &heard };
        assert_eq!(served.cost_for("ggml-org/Qwen4-35B-A3B-GGUF"), None, "nothing measured yet");
        let cost = ReadCost { read: continuum_sage::decide::DepthCost { steps: 1, shallowest: 0, deepest: 512, bands: Vec::new(), fit: None }, write: Some(Duration::from_millis(20)) };
        say.send_replace(Some(Arc::new(cost)));
        assert!(served.cost_for("ggml-org/Qwen4-35B-A3B-GGUF").is_some_and(|cost| cost.write == Some(Duration::from_millis(20))));
        assert_eq!(served.cost_for("/models/qwen4-35b-a3b.gguf"), None, "the file it was loaded from is not its id");
        assert_eq!(served.cost_for("another/model"), None);
        assert!(served.is("ggml-org/Qwen4-35B-A3B-GGUF") && !served.is("/models/qwen4-35b-a3b.gguf") && !served.is("another/model"));
    }
}
