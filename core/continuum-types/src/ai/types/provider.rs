//! What an adapter reports about itself and its embeddings: its health, its model's facts and cost, and the
//! embedding request and response shapes (moved whole from `types.rs`, which passed 1,000 lines).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::UsageMetrics;

/// Provider health status
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/ai/HealthStatus.ts")]
#[serde(rename_all = "camelCase")]
pub struct HealthStatus {
    pub status: HealthState,
    pub api_available: bool,
    #[ts(type = "number")]
    pub response_time_ms: u64,
    pub error_rate: f32,
    #[ts(type = "number")]
    pub last_checked: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/ai/HealthState.ts")]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Healthy,
    Degraded,
    Unhealthy,
    InsufficientFunds,
    RateLimited,
}

/// Model information — ALL fields REQUIRED.
/// The adapter knows its model. No optionals, no defaults, no guessing.
/// If an adapter can't provide a field, it's not ready to register.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/ai/ModelInfo.ts")]
#[serde(rename_all = "camelCase")]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub provider: String,
    /// What this model can do. ONE capability vocabulary across the whole
    /// substrate: [`crate::model_registry::Capability`]. There is no second
    /// enum and no bool mirror — modality routing (vision/audio bridge),
    /// tool-use gating, streaming, and embedding/image-gen support all read
    /// this set via [`ModelInfo::has`]. (#55 / #65 capability collapse —
    /// ModelCapability + ModalitySet deleted; #66 — supports_* bools deleted.)
    /// `Vec` (not the internal `BTreeSet`) is the idiomatic JSON-array shape
    /// for this wire DTO; the registry hands it an already-deduped set.
    pub capabilities: Vec<crate::model_registry::Capability>,
    pub context_window: u32,
    pub max_output_tokens: u32,
    pub cost_per_1k_tokens: CostPer1kTokens,
    /// Measured or estimated inference speed on current hardware.
    /// Used by RAG budget and slot coordination.
    #[ts(type = "number")]
    pub tokens_per_second: f32,
}

impl ModelInfo {
    /// Does this model declare `cap`? The ONE accessor — streaming, tool-use,
    /// vision, embedding all resolve here, never a bool mirror that can drift
    /// from `capabilities`. Mirrors [`crate::ai::adapter::AdapterCapabilities::has`].
    pub fn has(&self, cap: crate::model_registry::Capability) -> bool {
        self.capabilities.contains(&cap)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/ai/CostPer1kTokens.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct CostPer1kTokens {
    pub input: f64,
    pub output: f64,
}

/// Embedding request
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/ai/EmbeddingRequest.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingRequest {
    pub input: EmbeddingInput,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub provider: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/ai/EmbeddingInput.ts"
)]
#[serde(untagged)]
pub enum EmbeddingInput {
    Single(String),
    Multiple(Vec<String>),
}

/// Embedding response
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/ai/EmbeddingResponse.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingResponse {
    pub embeddings: Vec<Vec<f32>>,
    pub model: String,
    pub provider: String,
    pub usage: UsageMetrics,
    #[ts(type = "number")]
    pub response_time_ms: u64,
}


impl HealthStatus {
    /// A nominal-healthy status — the sensible default for adapters that
    /// don't run a real probe (in-process local adapters, test fixtures,
    /// heuristic adapters). Cloud adapters that DO probe their endpoint
    /// override `health_check` and build a status from the live result.
    pub fn healthy() -> Self {
        Self {
            status: HealthState::Healthy,
            api_available: true,
            response_time_ms: 0,
            error_rate: 0.0,
            last_checked: 0,
            message: None,
        }
    }
}

impl Default for HealthStatus {
    fn default() -> Self {
        Self {
            status: HealthState::Unhealthy,
            api_available: false,
            response_time_ms: 0,
            error_rate: 1.0,
            last_checked: 0,
            message: Some("Not checked".to_string()),
        }
    }
}
