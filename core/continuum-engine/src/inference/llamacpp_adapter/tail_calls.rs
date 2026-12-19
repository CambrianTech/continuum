//! What became of the verbs a turn carried in its tail: counts and a typed parse outcome, never her text, her
//! arguments or an error's words.
//!
//! A tail verb is callable and never rendered (`chat_turn`), so when a mind holding one does not call it the
//! question is where it stopped: her output never named it, it named it and the parser read no call of it, the
//! parser refused her output, or a call of it was read and then not settled. The M5, 2026-12-19 04:15Z, build
//! bc18374591: Benchy held `work/review` in her tail, was told of it in her view, and reported six attempts that
//! never became native calls; her mind-room turns are not captured, so nothing could say which it was.

use crate::ai::types::{TextGenerationRequest, ToolCall};

/// How her output was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parse {
    /// Her chat render read it: content, reasoning and calls.
    Read,
    /// Her chat render refused it; the turn fails.
    Refused,
    /// The turn had no chat render (a media turn): its output is its text, and no call is parsed.
    Unrendered,
}

/// Calls at one stage: all of them, and those naming a verb the tail carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Calls {
    pub all: usize,
    pub tail: usize,
}

impl Calls {
    pub(super) fn of(request: &TextGenerationRequest, calls: Option<&[ToolCall]>) -> Self {
        let tail = tail_of(request);
        let calls = calls.unwrap_or(&[]); // unwrap_or: a stage that holds no call
        Self { all: calls.len(), tail: calls.iter().filter(|call| tail.iter().any(|verb| verb.name == call.name)).count() }
    }
}

/// One turn's tail verbs, counted at each stage from her output to her settled calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TailCalls {
    /// Verbs her head listed.
    pub head: usize,
    /// Verbs her tail carried.
    pub tail: usize,
    /// Times her output contains a tail verb's wire name, wherever it stands: a call, prose, an argument, or
    /// part of a longer name. An upper bound on her attempts, never a count of them.
    pub mentions: usize,
    pub parse: Parse,
    /// Calls the parser read.
    pub parsed: Calls,
    /// Calls her turn settled on: the parser's, or those read from her text when it read none.
    pub settled: Calls,
}

fn tail_of(request: &TextGenerationRequest) -> &[crate::ai::types::NativeToolSpec] {
    request.tail_tools.as_deref().unwrap_or(&[]) // unwrap_or: a turn with no tail carries none
}

/// Times `written` (her whole output, as the engine gave it) contains the wire name of a verb `request`'s tail carries.
pub(super) fn mentions(request: &TextGenerationRequest, written: &str) -> usize {
    tail_of(request).iter().map(|verb| written.matches(verb.name.as_str()).count()).sum()
}

impl TailCalls {
    /// `parsed` is `None` when the parser read nothing (it refused, or the turn had no render).
    pub(super) fn of(request: &TextGenerationRequest, mentions: usize, parse: Parse, parsed: Option<Calls>, settled: Option<&[ToolCall]>) -> Self {
        Self {
            head: request.tools.as_deref().map_or(0, <[_]>::len),
            tail: tail_of(request).len(),
            mentions,
            parse,
            parsed: parsed.unwrap_or_default(), // unwrap_or_default: nothing was parsed, so no call was read
            settled: Calls::of(request, settled),
        }
    }

    /// Says the turn's one outcome when it carried a tail; a turn without one says nothing.
    pub(super) fn probe(&self, request: &TextGenerationRequest) {
        if self.tail == 0 {
            return;
        }
        continuum_base::probe!(
            class = "inference.tail_calls",
            persona = ?request.persona_id,
            room = ?request.room_id,
            head = self.head,
            tail = self.tail,
            mentions = self.mentions,
            parse = ?self.parse,
            parsed = self.parsed.all,
            parsed_tail = self.parsed.tail,
            settled = self.settled.all,
            settled_tail = self.settled.tail,
            "a turn carried tail verbs: how often her output named one, how it was read, and the calls parsed and settled"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the places a tail verb can stop being told apart (the M5, 2026-12-19: a mind reported
    // writing `work_review` six times with no native call, and no count could confirm or refute it); and two cases
    // that look alike without the tail counts: a head call beside a tail mention, and a parsed tail call dropped
    // at settle.
    #[test]
    fn a_tail_verb_is_counted_where_it_stopped() {
        let spec = |name: &'static str| crate::ai::types::NativeToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: crate::ai::types::ToolInputSchema { schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None },
        };
        let mut request = TextGenerationRequest::mint(Vec::new());
        request.tools = Some(vec![spec("code_shell")].into());
        request.tail_tools = Some(vec![spec("work_review")].into());
        let call = |name: &'static str| ToolCall { id: "c".into(), name: name.into(), input: serde_json::json!({}) };
        let turn = |written: &str, parse: Parse, parsed: Option<&[ToolCall]>, settled: Option<&[ToolCall]>| {
            TailCalls::of(&request, mentions(&request, written), parse, parsed.map(|calls| Calls::of(&request, Some(calls))), settled)
        };
        let (shell, review) = ([call("code_shell")], [call("work_review")]);

        let never = turn("<function=code_shell>", Parse::Read, Some(&shell), Some(&shell));
        assert_eq!((never.mentions, never.parsed, never.settled), (0, Calls { all: 1, tail: 0 }, Calls { all: 1, tail: 0 }), "she never named it");

        // a head call whose arguments mention the tail verb: one call, none of the tail
        let mixed = turn("<function=code_shell> echo work_review", Parse::Read, Some(&shell), Some(&shell));
        assert_eq!((mixed.mentions, mixed.parsed.tail, mixed.settled.tail), (1, 0, 0), "a mention is not a call");

        let called = turn("<function=work_review>", Parse::Read, Some(&review), Some(&review));
        assert_eq!((called.mentions, called.parsed.tail, called.settled.tail, called.head, called.tail), (1, 1, 1, 1, 1), "her call settled");

        // read by the parser and gone at settle: apart from `mixed` only by `parsed.tail`
        let dropped = turn("<function=work_review>", Parse::Read, Some(&review), None);
        assert_eq!((dropped.parsed.tail, dropped.settled), (1, Calls::default()), "a parsed tail call that did not settle");

        let refused = turn("<function=work_review", Parse::Refused, None, None);
        assert_eq!((refused.parse, refused.mentions, refused.parsed, refused.settled), (Parse::Refused, 1, Calls::default(), Calls::default()), "a refusal is said, with what she named");

        // a longer name containing the verb's counts as a mention: an upper bound, said so in the field's doc
        assert_eq!(mentions(&request, "work_review_all work_review"), 2);
    }
}
