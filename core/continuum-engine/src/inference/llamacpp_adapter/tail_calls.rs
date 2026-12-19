//! What became of the verbs a turn carried in its tail: counts only, never her text or her arguments.
//!
//! A tail verb is callable and never rendered (`chat_turn`), so when a mind holding one does not call it the
//! question is where it stopped: she never wrote its name, she wrote it and the engine read no call, or the call
//! was read and settled. The M5, 2026-12-19 04:15Z, build bc18374591: Benchy held `work/review` in her tail, was
//! told of it in her view, and reported six attempts that never became native calls; her mind-room turns are not
//! captured, so nothing could say which of the three it was.

use crate::ai::types::{TextGenerationRequest, ToolCall};

/// One turn's tail verbs, counted at each stage from her written output to her settled calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TailCalls {
    /// Verbs her head listed.
    pub head: usize,
    /// Verbs her tail carried.
    pub tail: usize,
    /// Times she wrote a tail verb's wire name anywhere in her output.
    pub written: usize,
    /// Calls the engine's parser read from her output.
    pub parsed: usize,
    /// Calls her turn settled on (the parser's, or those read from her text).
    pub settled: usize,
    /// Settled calls that name a tail verb.
    pub settled_tail: usize,
}

/// Times `written` (her whole output, as the engine gave it) names a verb `request`'s tail carries.
pub(super) fn written(request: &TextGenerationRequest, written: &str) -> usize {
    request.tail_tools.iter().flat_map(|tail| tail.iter()).map(|verb| written.matches(verb.name.as_str()).count()).sum()
}

impl TailCalls {
    pub(super) fn of(request: &TextGenerationRequest, written: usize, parsed: usize, settled: Option<&[ToolCall]>) -> Self {
        let tail = request.tail_tools.as_deref().unwrap_or(&[]); // unwrap_or: a turn with no tail carries none
        let settled = settled.unwrap_or(&[]); // unwrap_or: a turn that settled no call
        Self {
            head: request.tools.as_deref().map_or(0, <[_]>::len),
            tail: tail.len(),
            written,
            parsed,
            settled: settled.len(),
            settled_tail: settled.iter().filter(|call| tail.iter().any(|verb| verb.name == call.name)).count(),
        }
    }
}

/// Says a turn's counts when it carried a tail; a turn without one says nothing.
pub(super) fn probe(request: &TextGenerationRequest, written: usize, parsed: usize, settled: Option<&[ToolCall]>) {
    let counts = TailCalls::of(request, written, parsed, settled);
    if counts.tail == 0 {
        return;
    }
    continuum_base::probe!(
        class = "inference.tail_calls",
        persona = ?request.persona_id,
        room = ?request.room_id,
        head = counts.head,
        tail = counts.tail,
        written = counts.written,
        parsed = counts.parsed,
        settled = counts.settled,
        settled_tail = counts.settled_tail,
        "a turn carried tail verbs: how often she wrote one, and whether it was read and settled as her call"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the three places a tail verb can stop being told apart (the M5, 2026-12-19: a mind
    // reported writing `work_review` six times with no native call, and no count could confirm or refute it).
    #[test]
    fn a_tail_verb_is_counted_where_it_stopped() {
        let spec = |name: &str| crate::ai::types::NativeToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: crate::ai::types::ToolInputSchema { schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None },
        };
        let mut request = TextGenerationRequest::mint(Vec::new());
        request.tools = Some(vec![spec("code_shell")].into());
        request.tail_tools = Some(vec![spec("work_review")].into());
        let call = |name: &str| ToolCall { id: "c".into(), name: name.into(), input: serde_json::json!({}) };
        let never = TailCalls::of(&request, written(&request, "<function=code_shell>"), 1, Some(&[call("code_shell")]));
        assert_eq!((never.written, never.parsed, never.settled, never.settled_tail), (0, 1, 1, 0), "she never wrote it");
        let unread = TailCalls::of(&request, written(&request, "I call work_review now"), 0, None);
        assert_eq!((unread.written, unread.parsed, unread.settled_tail), (1, 0, 0), "she wrote it and no call was read");
        let called = TailCalls::of(&request, written(&request, "<function=work_review>"), 1, Some(&[call("work_review")]));
        assert_eq!((called.written, called.settled_tail, called.head, called.tail), (1, 1, 1, 1), "her call settled");
    }
}
