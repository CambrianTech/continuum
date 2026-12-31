//! The node's serving state: which model is live, whether it is ready and on what base, why it is held, and the
//! one watch every reader follows. It is what the rest of the system asks of serving, and it is not about a server
//! process: the process and its transport live in [`crate::inference::llama_server`], which this still asks for
//! the external-endpoint probe and the configured base until that seam is extracted behind the backend interface.

use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use ts_rs::TS;

use crate::inference::llama_server::{external_serving_pin, probe_external_serving, serving_v1_url, READY_TIMEOUT};

pub mod serving_hold;
mod snapshot;
mod state;
pub use snapshot::{
    await_ready_serving, await_snapshot_resettle, current_serving, has_reconciled, install_serving_state,
    mark_first_reconcile, serving_state_receiver, MultimodalSupport, NoModel, ServingSnapshot, SnapshotSettle, Unserved,
    DEFAULT_SERVING_WAIT, PROVIDER_ID, SERVING_TOPIC,
};
pub use state::ServingState;

#[cfg(test)]
mod tests;
