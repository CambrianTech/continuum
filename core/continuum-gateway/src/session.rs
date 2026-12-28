//! Capture follows the same identity as the engine. A one-off has its own
//! request id, even when two agents send identical prompts.

use std::sync::Arc;

use continuum_capture::capture_writer::Delivery;
use continuum_capture::prompt_capture::{CaptureLease, FramePromptCaptureSink, PromptCall, PromptCaptureSink};
use continuum_engine::ai::{TextGenerationRequest, TextGenerationResponse};
use uuid::Uuid;

fn session_of(request: &TextGenerationRequest) -> Uuid {
    match request.external {
        Some(key) => key.id(),
        None => request.request_id.as_uuid(),
    }
}

/// Why a call cannot be recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unrecordable {
    /// No capture writer runs on this node: a record said now would reach no disk.
    NoWriter,
    /// The call's submission could not be encoded as a frame.
    Unencodable,
}

/// The call cannot be recorded, so it is refused rather than served unrecorded (the capture
/// contract: no call outside the one capture, `continuum-capture`).
#[derive(Debug)]
pub(crate) struct CaptureUnavailable {
    session: Uuid,
    why: Unrecordable,
}

impl std::fmt::Display for CaptureUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let why = match self.why {
            Unrecordable::NoWriter => "no capture writer runs on this node",
            Unrecordable::Unencodable => "its submission could not be encoded",
        };
        write!(f, "this node cannot record session {} ({why}); the call is refused rather than served unrecorded", self.session)
    }
}

/// Start recording one call of `session` through the node's capture writer. A call that
/// cannot be recorded is refused, said in a probe and to the agent.
pub(crate) fn record(wire: &'static str, input: &crate::wire::Call) -> Result<CaptureLease, CaptureUnavailable> {
    let request = &input.request;
    let session = session_of(request);
    let refuse = |why: Unrecordable| {
        continuum_base::probe!(class = "gateway.capture_unavailable", session = %session, why = ?why, "this agent call is refused: it cannot be recorded");
        CaptureUnavailable { session, why }
    };
    if !continuum_capture::capture_writer::running() {
        return Err(refuse(Unrecordable::NoWriter));
    }
    let sink: Arc<dyn PromptCaptureSink> = Arc::new(FramePromptCaptureSink::external(session, Delivery::Node));
    let call = PromptCall { keep: continuum_engine::inference::lived::Keep::Whole,
        request_id: request.request_id,
        persona_id: session,
        room_id: Uuid::nil(),
        cycle_id: None,
        context_window: None,
        cause: wire,
        cause_root: None,
        replay_of: None,
        thread: None,
        terms: continuum_capture::prompt_capture::CapturedTerms::of(&input.terms),
    };
    let lease = CaptureLease::start(sink, &call, request);
    match lease.cursor() {
        Some(_) => Ok(lease),
        None => Err(refuse(Unrecordable::Unencodable)),
    }
}

/// End a recorded call with the generation's outcome. A call that never reaches this (the
/// agent left, dropping the generation) is recorded as cancelled by the lease's `Drop`.
pub(crate) fn settle(lease: &mut CaptureLease, outcome: &Result<TextGenerationResponse, crate::route::RouteError>) {
    match outcome {
        Ok(response) => lease.finish(Some(response), None),
        Err(error) => lease.finish(None, Some(&format!("{error:?}"))),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_engine::ai::{ChatMessage, MessageContent};

    fn request(system: &str, turns: &[(&str, &str)]) -> TextGenerationRequest {
        TextGenerationRequest {
            system_prompt: Some(system.into()),
            messages: turns
                .iter()
                .map(|(role, text)| ChatMessage { role: (*role).into(), content: MessageContent::Text((*text).into()), name: None, generated: None  })
                .collect(),
            ..TextGenerationRequest::mint(Vec::new())
        }
    }

    // what this catches: identical prompts joining unrelated callers in replay, or a
    // changed prompt splitting a continuing session from its engine identity.
    #[test]
    fn capture_follows_the_engine_across_edits_and_isolates_one_offs() {
        use continuum_base::external_session::{ExternalKey, Principal, SessionId};
        let mut first = request("coder", &[("user", "fix median")]);
        let mut other = request("coder", &[("user", "fix median")]);
        assert_eq!(session_of(&first), first.request_id.as_uuid());
        assert_ne!(session_of(&first), session_of(&other));
        let label = SessionId::from_digest([3; 32]);
        let key = ExternalKey::of(&Principal::from_digest([1; 32]), &label);
        first.external = Some(key);
        other.external = Some(ExternalKey::of(&Principal::from_digest([2; 32]), &label));
        assert_eq!(session_of(&first), key.id());
        assert_ne!(session_of(&first), session_of(&other));
        let mut edited = request("reviewer", &[("user", "check the result")]);
        edited.external = Some(key);
        assert_eq!(session_of(&first), session_of(&edited));
    }

    // what this catches: a call served unrecorded when nothing can record it (the probe-only
    // path of 34672ec73), invisible to the act inspector, replay and Dreaming. This test process
    // starts no capture writer, so the call is refused.
    #[test]
    fn a_call_no_writer_can_record_is_refused() {
        use crate::wire::Wire;
        let call = crate::wire::chat::Chat::decode(serde_json::json!({
            "model":"m","messages":[{"role":"user","content":"hi"}]
        })).expect("valid chat request");
        let Err(unavailable) = record("openai_chat", &call) else {
            panic!("test: a call with no capture writer must be refused");
        };
        let refused = crate::server::capture_refused::<crate::wire::chat::Chat>(&unavailable);
        assert_eq!(refused.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert!(unavailable.to_string().contains("no capture writer"), "the agent is told why: {unavailable}");
    }
}
