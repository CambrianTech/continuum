//! A model's native tool calls, assembled once for every path that reads them: the streamed
//! OpenAI-compatible response (its `delta.tool_calls` fragments) and the in-process engine (the
//! model's own chat parser). One owner decides a call's fate, so a call reads the same whichever
//! engine served her turn.

use continuum_tool_protocol::{GenerationEnd, ToolCall, UnparsedArguments};
use serde_json::Value;

use crate::ai::types::{ContentPart, TextGenerationRequest};

/// The calls her turn made: the engine's own calls when it read any, else the calls written in her
/// text, read against the tools her request offered. A model whose template or gateway leaves its
/// call in the content still acts (#293: four residents looped for hours on a lane declared native
/// while the model wrote its calls as text), and every provider reads it here, once, so nothing
/// downstream parses her text again to find a call. `None` when she made none.
pub(crate) fn settle(native: Option<Vec<ToolCall>>, text: &str, request: &TextGenerationRequest) -> Option<Vec<ToolCall>> {
    // Text recovery can recognize calls even with an empty offer. Respect the explicit choice first.
    if request.tools_disabled() {
        return None;
    }
    match native {
        Some(calls) if !calls.is_empty() => Some(calls),
        _ => {
            let written = crate::ai::json_in_prompt_tools::read_calls(text, request.offered_tools());
            (!written.is_empty()).then_some(written)
        }
    }
}

/// A response's content blocks: her visible text, then each call as a `ToolUse` part. `None` when
/// she wrote nothing and called nothing.
pub(crate) fn content_blocks(text: &str, calls: Option<&[ToolCall]>) -> Option<Vec<ContentPart>> {
    let mut blocks = Vec::new();
    if !text.is_empty() {
        blocks.push(ContentPart::Text { text: text.to_owned() });
    }
    for call in calls.into_iter().flatten() {
        blocks.push(ContentPart::ToolUse { id: call.id.clone(), name: call.name.clone(), input: call.input.clone() });
    }
    (!blocks.is_empty()).then_some(blocks)
}

use super::sse_stream::StreamToolAccum;

/// The calls a generation made, or `None` when it made none. A call with no name is no call. A
/// call whose arguments do not parse as JSON is a real failure of the generation, decided here, the
/// one seam that knows why it stopped: the output limit cut it (never a retry: the same call
/// re-cuts) or she wrote bad JSON (a retry). The fate is typed in the call, so no reader infers it
/// from a JSON EOF (`continuum_tool_protocol::call_ending`, ONE-ACT 6b). The old wrap of the text as
/// `{"_raw": …}` had no reader and destroyed the cause (#334).
pub(crate) fn assemble(raw: impl IntoIterator<Item = StreamToolAccum>, end: GenerationEnd) -> Option<Vec<ToolCall>> {
    let calls: Vec<ToolCall> = raw
        .into_iter()
        .filter(|call| !call.name.is_empty())
        .map(|call| {
            let arg_len = call.arguments.len();
            let input: Value = match UnparsedArguments::parse(call.arguments, end) {
                Ok(value) => value,
                Err(unparsed) => {
                    continuum_base::probe!(
                        class = "ai.tool_call.unparseable_args",
                        tool = call.name.as_str(),
                        cut = matches!(unparsed, UnparsedArguments::Cut { .. }),
                        arg_len,
                        // The whole blob rides in the call's input below; the probe names its size.
                        "model emitted tool arguments that are not valid JSON — the call cannot be honored as written",
                    );
                    unparsed.into_input()
                }
            };
            ToolCall { id: call.id, name: call.name, input }
        })
        .collect();
    (!calls.is_empty()).then_some(calls)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a text-only turn becoming executable through native calls or text recovery.
    #[test]
    fn explicit_none_keeps_call_examples_inert() {
        let mut request = TextGenerationRequest::mint(Vec::new());
        let text = r#"{"function":"code/list","path":"."}"#;
        assert!(settle(None, text, &request).is_some());
        request.tool_choice = Some(crate::ai::types::ToolChoice::Mode("none".into()));
        assert!(settle(None, text, &request).is_none());
        let native = vec![ToolCall { id: "n".into(), name: "code/read".into(), input: serde_json::json!({}) }];
        assert!(settle(Some(native), text, &request).is_none());
    }

    // what this catches: #293 starvation — a lane declared native while the model wrote its call as
    // text; the call must still be read (and only when the engine read none of its own).
    #[test]
    fn a_call_written_as_text_is_read_when_the_engine_read_none() {
        let request = TextGenerationRequest::mint(Vec::new());
        let text = "Let me check.\n```json\n{\"function\": \"code/list\", \"path\": \".\"}\n```";
        let Some(calls) = settle(None, text, &request) else { panic!("her written call was not read") };
        assert!(matches!(calls.as_slice(), [call] if call.name == "code/list" && call.input == serde_json::json!({ "path": "." })), "{calls:?}");
        let native = vec![ToolCall { id: "n".into(), name: "code/read".into(), input: serde_json::json!({}) }];
        assert_eq!(settle(Some(native.clone()), text, &request), Some(native), "the engine's own calls win");
        assert_eq!(settle(None, "just words", &request), None);
    }
}
