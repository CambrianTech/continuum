//! Where a request ran and what that seat says of it: observability beside an answer, never a routing decision.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Caller-observed wire receipt. The responding peer identifies the authenticated
/// reply author; model/serving details remain responder-reported, including any
/// inference the responder delegated onward.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/ai/RemoteInferenceReceipt.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct RemoteInferenceReceipt {
    pub requested_peer: String,
    pub responding_peer: String,
    pub correlation_id: String,
    /// Caller elapsed time across the remote request, in milliseconds.
    #[ts(type = "number")]
    pub elapsed_ms: u64,
}

/// Routing observability info
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/ai/RoutingInfo.ts")]
#[serde(rename_all = "camelCase")]
pub struct RoutingInfo {
    pub provider: String,
    pub is_local: bool,
    pub routing_reason: String,
    #[serde(default)]
    pub adapters_applied: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_mapped: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_requested: Option<String>,
    /// The context window the SERVING node's lane was serving when it answered,
    /// in tokens. Stamped by the responder so a requester on another node learns
    /// the window it is really budgeting against (card 1ab60567: the 5090 moved
    /// from 24,832 to 26,112 under two off-box citizens and nothing said so).
    /// Absent when the answer did not come from a local served lane.
    #[ts(optional)]
    pub served_context_window: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub remote: Option<RemoteInferenceReceipt>,
    /// How many of the camera views that came with the request its turn read, said by the seat that ran it: her node
    /// counts a view as seen on this, never on an answer. Absent when none came.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub views_read: Option<u32>,
}

impl RoutingInfo {
    /// Stamp the caller's selected route without discarding serving metadata.
    pub fn stamp<'a>(
        routing: &'a mut Option<Self>,
        provider: &str,
        is_local: bool,
        reason: &str,
    ) -> &'a mut Self {
        let route = routing.get_or_insert_with(|| Self {
            provider: String::new(),
            is_local,
            routing_reason: reason.to_string(),
            adapters_applied: Vec::new(),
            model_mapped: None,
            model_requested: None,
            served_context_window: None,
            remote: None,
            views_read: None,
        });
        if route.provider != provider {
            route.provider.clear();
            route.provider.push_str(provider);
        }
        route.is_local = is_local;
        route
    }
}
