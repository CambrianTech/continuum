//! How a turn left the adapter, and what became of the verbs it carried in its tail: counts and a typed parse
//! outcome on the one exit probe, never her text, her arguments or an error's words.
//!
//! A tail verb is callable and never rendered (`chat_turn`), so when a mind holding one does not call it the
//! question is where it stopped: her output never named it, it named it and the parser read no call of it, the
//! parser refused her output, or a call of it was read and then not settled. The M5, 2026-12-19 04:15Z, build
//! bc18374591: Benchy held `work/review` in her tail, was told of it in her view, and reported six attempts that
//! never became native calls; her mind-room turns are not captured, so nothing could say which it was.

use continuum_types::ai::types::{NativeToolSpec, TextGenerationRequest, ToolCall};

/// Calls at one stage: all of them, and those naming a verb the tail carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Calls {
    pub all: usize,
    pub tail: usize,
}

impl Calls {
    pub(super) fn of(request: &TextGenerationRequest, calls: Option<&[ToolCall]>) -> Self {
        let calls = calls.into_iter().flatten();
        let (mut all, mut tail) = (0, 0);
        for call in calls {
            all += 1;
            if tail_of(request).any(|verb| verb.name == call.name) {
                tail += 1;
            }
        }
        Self { all, tail }
    }
}

/// How her output was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Parse {
    /// Her chat render read it, and these are the calls it read (before any is settled).
    Read(Calls),
    /// Her chat render refused it; the turn fails.
    Refused,
    /// The turn had no chat render (a media turn): its output is its text, and no call is parsed.
    Unrendered,
}

/// One turn's tail verbs, counted at each stage from her output to her settled calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TailCalls {
    /// Verbs her head listed.
    pub head: usize,
    /// Verbs her tail carried.
    pub tail: usize,
    pub mentions: Mentions,
    pub parse: Parse,
    /// Calls her turn settled on: the parser's, or those read from her text when it read none.
    pub settled: Calls,
}

fn tail_of(request: &TextGenerationRequest) -> impl Iterator<Item = &NativeToolSpec> {
    request.tail_tools.iter().flat_map(|tail| tail.iter())
}

/// Where her output (whole, as the engine gave it) names a verb her tail carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Mentions {
    /// Times the wire name appears anywhere: a call, prose, an argument, or part of a longer name. An upper bound
    /// on her attempts, never a count of them.
    pub named: usize,
    /// Of those, times the name directly follows `=` or `"`: the two ways a chat template opens a call by name
    /// (`<function=name>`, `"name": "name"`). Diagnostic only, as `wrote_nothing`'s marker is: a mark in generated
    /// text is never authority to dispatch a call. Marks with no parsed tail call say she opened one nothing read.
    pub marked: usize,
}

pub(super) fn mentions(request: &TextGenerationRequest, written: &str) -> Mentions {
    let mut found = Mentions::default();
    for verb in tail_of(request) {
        for (at, _) in written.match_indices(verb.name.as_str()) {
            found.named += 1;
            if written[..at].ends_with(['=', '"']) {
                found.marked += 1;
            }
        }
    }
    found
}

impl TailCalls {
    pub(super) fn of(request: &TextGenerationRequest, mentions: Mentions, parse: Parse, settled: Option<&[ToolCall]>) -> Self {
        Self { head: request.tools.iter().map(|head| head.len()).sum(), tail: tail_of(request).count(), mentions, parse, settled: Calls::of(request, settled) }
    }
}

/// A turn leaving the adapter: what it generated, how long it took, and its tail verbs' fate.
pub(super) struct Exit<'m> {
    pub model: &'m str,
    pub tokens: usize,
    pub text_len: usize,
    pub elapsed: std::time::Duration,
    pub tail: TailCalls,
}

impl Exit<'_> {
    /// The inference exit seam, paired with `inference.generate.enter`: said once for every turn that generated,
    /// a turn whose output the parser refused included. `tok_per_sec` is `None` for a turn that took no time.
    pub(super) fn said(&self) {
        let seconds = self.elapsed.as_secs_f64();
        continuum_base::probe!(
            class = "inference.generate.exit",
            model = self.model,
            tokens_out = self.tokens,
            text_len = self.text_len,
            duration_ms = self.elapsed.as_millis() as u64,
            tok_per_sec = ?(seconds > 0.0).then(|| self.tokens as f64 / seconds),
            head = self.tail.head,
            tail = self.tail.tail,
            tail_named = self.tail.mentions.named,
            tail_marked = self.tail.mentions.marked,
            parse = ?self.tail.parse,
            settled = self.tail.settled.all,
            settled_tail = self.tail.settled.tail,
            "generate_text exit"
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
        let spec = |name: &'static str| NativeToolSpec {
            name: name.into(),
            description: String::new(),
            input_schema: continuum_types::ai::types::ToolInputSchema { schema_type: "object".into(), properties: serde_json::json!({}), required: None, definitions: None },
        };
        let mut request = TextGenerationRequest::mint(Vec::new());
        request.tools = Some(vec![spec("code_shell")].into());
        request.tail_tools = Some(vec![spec("work_review")].into());
        let call = |name: &'static str| ToolCall { id: "c".into(), name: name.into(), input: serde_json::json!({}) };
        let read = |written: &str, parsed: &[ToolCall], settled: Option<&[ToolCall]>| {
            TailCalls::of(&request, mentions(&request, written), Parse::Read(Calls::of(&request, Some(parsed))), settled)
        };
        let (shell, review) = ([call("code_shell")], [call("work_review")]);
        let (one_head, one_tail) = (Calls { all: 1, tail: 0 }, Calls { all: 1, tail: 1 });

        let never = read("<function=code_shell>", &shell, Some(&shell));
        assert_eq!((never.mentions.named, never.parse, never.settled), (0, Parse::Read(one_head), one_head), "she never named it");

        // a head call whose arguments mention the tail verb: one call, none of the tail
        let mixed = read("<function=code_shell> echo work_review", &shell, Some(&shell));
        assert_eq!((mixed.mentions, mixed.parse, mixed.settled), (Mentions { named: 1, marked: 0 }, Parse::Read(one_head), one_head), "a mention is not a call");

        let called = read("<function=work_review>", &review, Some(&review));
        assert_eq!((called.mentions, called.parse, called.settled, called.head, called.tail), (Mentions { named: 1, marked: 1 }, Parse::Read(one_tail), one_tail, 1, 1), "her call settled");

        // read by the parser and gone at settle: apart from `mixed` only by the parsed tail count
        let dropped = read("<function=work_review>", &review, None);
        assert_eq!((dropped.parse, dropped.settled), (Parse::Read(one_tail), Calls::default()), "a parsed tail call that did not settle");

        let refused = TailCalls::of(&request, mentions(&request, "<function=work_review"), Parse::Refused, None);
        assert_eq!((refused.parse, refused.mentions.marked, refused.settled), (Parse::Refused, 1, Calls::default()), "a refusal is said, with what she named");

        // a longer name containing the verb's counts as a mention: an upper bound, said so in the field's doc
        assert_eq!(mentions(&request, "work_review_all work_review").named, 2);
        // the JSON way of opening a call by name is marked too; she opened one and nothing read it
        let unread = read(r#"I will {"name": "work_review"}"#, &shell, Some(&shell));
        assert_eq!((unread.mentions.marked, unread.parse), (1, Parse::Read(one_head)), "a call she opened that the parser did not read");
    }
}
