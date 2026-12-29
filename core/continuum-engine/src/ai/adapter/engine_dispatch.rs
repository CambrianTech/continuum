//! How each of this crate's adapters honours a mind's dispatch terms (`DispatchTermsPolicy`).

use crate::ai::adapter::{generate_without_thinking, refuse_reading, refuse_schema, refuse_unenforceable_admission, Dispatched, DispatchTermsPolicy, GenerationChunk};
use crate::ai::inference_error::InferenceError;
use crate::ai::types::{DispatchTerms, TextGenerationRequest, TextGenerationResponse};

// The heuristic test adapter answers canned text: it never thinks. It exists only under the
// test-fixtures gate its module carries, so its policy does too.
#[cfg(any(test, feature = "test-fixtures"))]
continuum_types::dispatch_without_thinking!(crate::ai::heuristic_adapter::HeuristicInferenceAdapter);
/// The cloud Anthropic adapter sends no `thinking` block, so its turns never think; it has no
/// structured-output parameter, so a JSON schema is refused rather than answered unconstrained. A role's reading
/// of a mind is refused first.
#[async_trait::async_trait]
impl DispatchTermsPolicy for crate::ai::anthropic_adapter::AnthropicAdapter {
    async fn generate_admitted(
        &self,
        request: TextGenerationRequest,
        terms: DispatchTerms,
        sink: tokio::sync::mpsc::UnboundedSender<GenerationChunk>,
    ) -> Result<TextGenerationResponse, InferenceError> {
        refuse_reading(&request)?; // a cloud is a wire: a mind's private episodes never leave this process
        refuse_schema(&request)?;
        generate_without_thinking(self, request, terms, sink).await
    }
}

/// The in-process llama adapter: it enforces a JSON schema through its template's grammar, and
/// carries a think budget itself (llama.cpp's reasoning-budget
/// sampler, bounded by the template's own thinking tags, in `generate_text`), the budget
/// llama-server enforced; an admission it cannot enforce is refused typed.
#[async_trait::async_trait]
impl DispatchTermsPolicy for crate::inference::llamacpp_adapter::LlamaCppAdapter {
    async fn generate_admitted(
        &self,
        request: TextGenerationRequest,
        terms: DispatchTerms,
        sink: tokio::sync::mpsc::UnboundedSender<GenerationChunk>,
    ) -> Result<TextGenerationResponse, InferenceError> {
        // A JSON schema is enforced, not refused: her render hands it to the template, which makes
        // it the turn's grammar (`chat_turn::chat_request`).
        refuse_unenforceable_admission(&request, &terms)?;
        crate::ai::adapter::AIProviderAdapter::generate_stream_checked(self, request, sink, Dispatched::under(&terms)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Cormac on #6745): a role's reading of a mind sent to a cloud. The Anthropic adapter builds
    // its own body, so the refusal in `finish_body` never ran for it; here it is refused typed before a key is asked.
    #[tokio::test]
    async fn a_roles_reading_of_a_mind_is_refused_by_the_cloud_adapter() {
        if let Err(refused) = crate::model_registry::init_global() {
            panic!("the seed catalog loads: {refused}");
        }
        let adapter = match crate::ai::anthropic_adapter::AnthropicAdapter::new() {
            Ok(adapter) => adapter,
            Err(refused) => panic!("the catalog names Anthropic's models: {refused}"),
        };
        let reading = TextGenerationRequest { reads: Some(uuid::Uuid::from_u128(7)), ..TextGenerationRequest::mint(Vec::new()) };
        let (sink, _chunks) = tokio::sync::mpsc::unbounded_channel();
        let terms = DispatchTerms::thinking(crate::ai::types::Think::ModelDefault);
        assert_eq!(adapter.generate_admitted(reading, terms, sink).await.err(), Some(InferenceError::ReadingUncarried));
    }
}
