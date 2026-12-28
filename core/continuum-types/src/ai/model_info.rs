//! A catalog model as what an adapter reports: the same fields, the registry's own capabilities.

use super::types::{CostPer1kTokens, ModelInfo};
use crate::model_registry::Model;

impl From<&Model> for ModelInfo {
    fn from(m: &Model) -> Self {
        // Display name — fall back to id if TOML didn't supply one. The
        // fallback is intentionally ugly (full id, often dotted hf.co paths)
        // so the empty-name case surfaces at UI time and the catalog gets fixed.
        let name = m.name.clone().unwrap_or_else(|| m.id.clone()); // unwrap_or_else: a model with no display name shows its id, so the empty name is seen and the catalog fixed

        ModelInfo {
            id: m.id.clone(),
            name,
            provider: m.provider.clone(),
            // ONE vocabulary — clone the registry's capability set verbatim.
            capabilities: m.capabilities.iter().copied().collect(),
            context_window: m.context_window,
            max_output_tokens: m.max_output_tokens,
            cost_per_1k_tokens: CostPer1kTokens {
                input: m.cost_input_per_1k as f64,
                output: m.cost_output_per_1k as f64,
            },
            tokens_per_second: m.tokens_per_second,
        }
    }
}
