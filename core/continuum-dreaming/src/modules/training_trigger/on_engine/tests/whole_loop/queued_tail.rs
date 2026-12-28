//! A queued lesson that is only the tail of what she was sent (card bca40b98).
#![cfg(test)]

use super::*;

// what this catches (card bca40b98, 2026-12-27): a queued lesson that is only what followed her last generation, taught
// as if it were all she was sent. One whose request gives the cut away is withdrawn; one nothing vouches for, its
// capture gone, is withdrawn under its own reason; one said to be whole waits its turn.
#[tokio::test]
async fn a_queued_tail_is_withdrawn_and_a_whole_call_is_taught() {
    use crate::ai::types::{ChatMessage, TextGenerationRequest};
    use crate::inference::lived::PromptHeld;
    let home = tempfile::tempdir().expect("test: home"); // test fixture
    let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
    continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await;
    let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
    let state = trigger.state.clone(); // the fixture's own handle
    let persona = Uuid::new_v4();
    let example = |said: &str, held: PromptHeld, view: Option<u32>| {
        let mut request = TextGenerationRequest::mint(vec![ChatMessage::text("user", "what did the build say?")]);
        request.view_messages = view;
        let capture = format!("{}/{}", Uuid::new_v4(), request.request_id);
        let response = crate::ai::types::TextGenerationResponse {
            text: said.into(), finish_reason: crate::ai::FinishReason::Stop, model: "qwen".into(), provider: "fixture".into(), usage: crate::ai::UsageMetrics::default(),
            response_time_ms: 0, request_id: request.request_id, content: None, tool_calls: None, reasoning: None, routing: None, error: None, timing: None, generated: None,
        };
        let call = crate::genome::fine_tuning::LivedCall { capture, request, response, prompt_held: held };
        crate::genome::fine_tuning::types::TrainingExample { metadata: Some(serde_json::json!({ "source": "card-credit" })), lived: Some(call), ..ex("what did the build say?", said) }
    };
    // a capture retention removed and a name that is no capture's are told apart, and neither is asked again
    let mut nameless = example("its capture is no capture's name", PromptHeld::Unsaid, None);
    let gone = example("its capture is gone", PromptHeld::Unsaid, None);
    if let Some(call) = nameless.lived.as_mut() {
        call.capture = "no cursor".into();
    }
    for (asked, why) in [(&nameless, lived::NotTaught::NoCapture), (&gone, lived::NotTaught::CaptureGone)] {
        assert_eq!(lived::not_taught(persona, asked).await.expect("test: answered"), Some(why));
    }
    for queued in [
        example("a tail its request gives away", PromptHeld::Unsaid, Some(519)),
        example("a tail its capture named", PromptHeld::Tail, None),
        example("nothing vouches for it", PromptHeld::Unsaid, Some(1)),
        example("whole", PromptHeld::Whole, Some(1)),
    ] {
        let params = serde_json::json!({ "personaId": persona, "personaName": "tail-fixture", "baseModel": "qwen", "traitKind": "code", "examples": [queued], "source": "operator_curated" });
        assert_eq!(executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes")["success"], true);
    }
    let key = BucketKey { persona_id: persona, trait_kind: "code".into(), base_model: "qwen".into() };
    let waiting = state.counts_of(&key).await.expect("test: read");
    assert_eq!(waiting.len(), 4);
    let kept = Arc::new(Kept::default());
    let port: Arc<dyn LearnPort> = kept.clone(); // the engine the test plays
    state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
    match kept.0.lock().first() {
        Some(Learning::Measure(measure)) => assert_eq!(told(&measure.sized_for).and_then(<[_]>::last).map(|reply| &reply["content"]), Some(&serde_json::json!("whole"))),
        _ => panic!("test: measured"),
    }
    assert_eq!(state.counts_of(&key).await.expect("test: read").len(), 1, "the three nothing shows to be whole are withdrawn");
}
