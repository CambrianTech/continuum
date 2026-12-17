//! How much an outside call needs the engine, said where it enters: the rule a resident's own turn follows
//! (`urgency_of` in her deliberation). Unsaid, a call reads as background work, which has no wait bound: three 55-row
//! `ai/generate` probes that said nothing waited 33 s, 100 s and over 320 s behind two residents' turns (the 5090,
//! 2026-12-17 09:03Z to 09:26Z), and every gateway call said nothing.

use continuum_engine::ai::{ContentPart, MessageContent, TextGenerationRequest};
use continuum_sage::component::Urgency;

/// Want when the call carries a tool's result back, an agent going on with its own work; otherwise someone spoke and
/// waits for the answer, which is Urgent.
pub(crate) fn of(request: &TextGenerationRequest) -> Urgency {
    let resumes = request.messages.last().is_some_and(|last| match &last.content {
        MessageContent::Parts(parts) => parts.iter().any(|part| matches!(part, ContentPart::ToolResult { .. })),
        MessageContent::Text(_) => false,
    });
    if resumes { Urgency::Want } else { Urgency::Urgent }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route;
    use crate::wire::{anthropic::Anthropic, chat::Chat, responses::Responses, Wire};
    use continuum_engine::ai::heuristic_adapter::HeuristicInferenceAdapter;
    use continuum_engine::ai::AIProviderAdapter;
    use serde_json::{json, Value};
    use std::sync::Arc;
    use tokio::sync::{mpsc, watch};

    fn decoded<W: Wire>(body: Value) -> TextGenerationRequest {
        match W::decode(body) {
            Ok(call) => call.request,
            Err(refused) => panic!("test: {} refused its body: {}", W::NAME, refused.0),
        }
    }

    /// The same two moments in every format: someone spoke, and an agent carries its tool's result back.
    fn calls() -> [(TextGenerationRequest, Urgency); 6] {
        [
            (decoded::<Anthropic>(json!({"model": "m", "max_tokens": 8, "messages": [{"role": "user", "content": "hi"}]})), Urgency::Urgent),
            (decoded::<Chat>(json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]})), Urgency::Urgent),
            (decoded::<Responses>(json!({"model": "m", "input": "hi"})), Urgency::Urgent),
            (decoded::<Anthropic>(json!({"model": "m", "max_tokens": 8, "messages": [
                {"role": "user", "content": "list"},
                {"role": "assistant", "content": [{"type": "tool_use", "id": "t1", "name": "ls", "input": {}}]},
                {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "a.rs"}, {"type": "text", "text": "a reminder"}]}]})), Urgency::Want),
            (decoded::<Chat>(json!({"model": "m", "messages": [
                {"role": "user", "content": "list"},
                {"role": "assistant", "content": null, "tool_calls": [{"id": "t1", "type": "function", "function": {"name": "ls", "arguments": "{}"}}]},
                {"role": "tool", "tool_call_id": "t1", "content": "a.rs"}]})), Urgency::Want),
            (decoded::<Responses>(json!({"model": "m", "input": [
                {"type": "message", "role": "user", "content": "list"},
                {"type": "function_call", "call_id": "t1", "name": "ls", "arguments": "{}"},
                {"type": "function_call_output", "call_id": "t1", "output": "a.rs"}]})), Urgency::Want),
        ]
    }

    // what this catches: an outside call reaching the engine with no need, so it waits as a dream does, on either path
    // (the whole answer or the stream), in any of the three formats.
    #[tokio::test]
    async fn every_call_reaches_the_engine_with_its_need() {
        let (recorder, stated) = watch::channel(Urgency::Content);
        let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new().with_need_recorder(recorder));
        for (request, need) in calls() {
            route::generate(&adapter, request).await.expect("test: the whole answer");
            assert_eq!(*stated.borrow(), need, "the whole answer");
        }
        for (request, need) in calls() {
            let (sink, _chunks) = mpsc::unbounded_channel();
            route::stream(&adapter, request, sink).await.expect("test: the stream");
            assert_eq!(*stated.borrow(), need, "the stream");
        }
    }
}
