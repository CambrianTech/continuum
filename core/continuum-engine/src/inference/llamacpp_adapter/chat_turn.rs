//! Her turn through the model's own chat handling (serving S2b, slice 1): the request renders through
//! the GGUF's template with her tools, as llama-server would render it, and what the model writes is
//! parsed by the same render into content, reasoning and native tool calls.
//!
//! Owners reused, nothing parallel: the messages and tools are [`request_body::wire_messages`] and
//! [`request_body::openai_tools`] (what serving sends and the trainer renders a lived turn from), and
//! the calls are assembled by [`native_tool_calls::assemble`] (what the streamed path uses). One
//! [`llama::ChatRender`] serves the request from its render to its final parse.
//!
//! Her sampler is the render's (`llama::ChatRender::sampler`, upstream's common_sampler from the same chat
//! params llama-server derives one from): the lazy tool grammar, the generation prompt and the think
//! budget. Its extra stops go to the engine's stop matching.

use continuum_tool_protocol::GenerationEnd;
use serde_json::{json, Value};

use super::*;
use continuum_types::ai::types::{ChatMessage, ToolCall};
use crate::inference::native_tool_calls;
use crate::inference::request_body::{openai_tool_choice, openai_tools, wire_messages};
use crate::inference::sse_stream::StreamToolAccum;

/// Why her turn could not go through the model's chat handling.
#[derive(Debug, thiserror::Error)]
pub enum ChatTurnError {
    #[error(transparent)]
    Refused(#[from] llama::ChatRefusal),
    #[error(transparent)]
    InvalidToolChoice(#[from] continuum_types::ai::types::ToolChoiceError),
    /// A continuation's render holds its stub turn's mark other than exactly once, so where her turn ends in it
    /// is unknown.
    #[error("the continuation's render holds its stub turn {found} times, not once")]
    TailUnmarked { found: usize },
}

/// Where her view ends: inside the prompt this render produced (its first `n` bytes, by construction:
/// the same render with its generation prompt stripped), or a text rendered apart when her view holds
/// fewer messages than the request.
pub(super) enum View {
    Held(usize),
    Rendered(String),
}

impl View {
    /// Her view's text: a slice of `prompt` itself when it is held there (never a copy), else its own.
    pub(super) fn of<'a>(&'a self, prompt: &'a str) -> Option<&'a str> {
        match self {
            Self::Held(bytes) => prompt.get(..*bytes),
            Self::Rendered(text) => Some(text),
        }
    }
}

/// The text of her prompt her next act will hold unchanged: her view's messages
/// (`request.view_messages`, where cognition says her next act stops matching), rendered by the same
/// templates with the generation prompt taken off. The engine checkpoints her there, so a next act
/// that keeps it prefills only what follows (CONTINUUM-ENGINE 4.15). `None` for a turn with no view.
pub(super) fn view_text(
    request: &TextGenerationRequest,
    full: &llama::ChatRender,
    thinking: bool,
    render: impl FnOnce(&Value) -> Result<llama::ChatRender, ChatTurnError>,
) -> Result<Option<View>, ChatTurnError> {
    prefix_text(request, full, |held| render(&thinking_request_of(request, held, thinking)?), request.view_messages)
}

/// Her settled front's text (`request.settled_messages`, what her next epoch start renders again), rendered as her view
/// is: where a collapse keeps her, so the engine checkpoints her there (`Seams::settled`).
pub(super) fn settled_text(
    request: &TextGenerationRequest,
    full: &llama::ChatRender,
    thinking: bool,
    render: impl FnOnce(&Value) -> Result<llama::ChatRender, ChatTurnError>,
) -> Result<Option<View>, ChatTurnError> {
    prefix_text(request, full, |held| render(&thinking_request_of(request, held, thinking)?), request.settled_messages)
}

/// The text of her first `held` messages as her prompt renders them (`render`, under her turn's thinking), the
/// generation prompt taken off.
fn prefix_text(
    request: &TextGenerationRequest,
    full: &llama::ChatRender,
    render: impl FnOnce(&[ChatMessage]) -> Result<llama::ChatRender, ChatTurnError>,
    held: Option<u32>,
) -> Result<Option<View>, ChatTurnError> {
    let Some(held) = held.and_then(|held| usize::try_from(held).ok()) else { return Ok(None) };
    if held >= request.messages.len() {
        return Ok(full.held().map(|held| View::Held(held.len())));
    }
    Ok(render(&request.messages[..held])?.held().map(|held| View::Rendered(held.to_owned())))
}

/// The OpenAI-shaped request her template renders, for `messages` under `request`'s terms: her wire messages, her tools when she has
/// any, and the JSON schema her answer must follow when the caller asked for one: the template turns
/// it into the turn's grammar (wrapped so it constrains her answer, never her thinking), exactly as
/// llama-server did.
pub(super) fn chat_request(request: &TextGenerationRequest, messages: &[ChatMessage]) -> Result<Value, ChatTurnError> {
    request_with_wire(request, wire_messages(messages, request.system_prompt.as_deref(), false, false, LLAMACPP_PROVIDER_ID))
}

fn request_with_wire(request: &TextGenerationRequest, wire: Vec<Value>) -> Result<Value, ChatTurnError> {
    let mut body = json!({
        "messages": wire,
        "add_generation_prompt": true,
    });
    if let Some(tools) = request.tools.as_deref().filter(|tools| !request.tools_disabled() && !tools.is_empty()) {
        body["tools"] = json!(openai_tools(tools));
    }
    request.validate_tool_choice()?;
    if let Some(choice) = &request.tool_choice {
        body["tool_choice"] = openai_tool_choice(choice);
    }
    if let Some(continuum_types::ai::types::ResponseFormat::JsonSchema { json_schema }) = &request.response_format {
        body["json_schema"] = json_schema.schema.clone();
    }
    if let Some(tail) = request.tail_tools.as_deref().filter(|tools| !request.tools_disabled() && !tools.is_empty()) {
        body["tail_tools"] = json!(openai_tools(tail));
    }
    Ok(body)
}

/// Her request with the turn's thinking term: off only when the turn states a zero think budget, so
/// the template renders no thinking for it; otherwise the template's default, on.
pub fn thinking_request(request: &TextGenerationRequest, thinking: bool) -> Result<Value, ChatTurnError> {
    thinking_request_of(request, &request.messages, thinking)
}

/// [`thinking_request`] for `messages`, a part of hers read in place: a prompt rendered in pieces copied her whole
/// conversation for every turn she had written (2026-12-17).
pub(super) fn visual_request(request: &TextGenerationRequest, thinking: bool, message: usize) -> Result<(Value, Vec<u32>), ChatTurnError> {
    let mut indices = Vec::new();
    use crate::inference::request_body::{Served, Takes};
    let (mut wire, _) = crate::inference::request_body::wire_with_origins(
        &request.messages, request.system_prompt.as_deref(),
        Served { vision: Takes::Told, audio: Takes::Told, provider: LLAMACPP_PROVIDER_ID, mark: None },
        |source, index| if source == message { indices.push(index) },
    );
    // Pixels already belong to FrameInputs. A tool reply leaves the observation
    // in a one-part array, but native chat tracks occurrences only on strings.
    // Move just that text into the selected user slot. The renderer still has
    // to prove the exact occurrence and bytes before we use any image offsets.
    let mut selected = Vec::new();
    for index in indices {
        let row = &mut wire[index];
        if row["role"] != "user" {
            continue;
        }
        let content = &mut row["content"];
        if let Value::Array(parts) = content {
            if let [part] = parts.as_mut_slice() {
                if part["type"] == "text" && part["text"].is_string() {
                    *content = part["text"].take();
                }
            }
        }
        if let Ok(id) = u32::try_from(index) {
            selected.push(id);
        }
    }
    let mut body = request_with_wire(request, wire)?;
    body["enable_thinking"] = json!(thinking);
    Ok((body, selected))
}

pub(super) fn thinking_request_of(request: &TextGenerationRequest, messages: &[ChatMessage], thinking: bool) -> Result<Value, ChatTurnError> {
    let mut body = chat_request(request, messages)?;
    body["enable_thinking"] = json!(thinking);
    Ok(body)
}

/// A stub ask and turn ahead of a continuation's messages, each a private-use character no text of hers holds: the
/// template renders the messages after an assistant turn exactly as it does after hers, and the stub turn's mark
/// says where her turn's words end ([`tail_of`]). The ask is there because a template may require a user query
/// before an assistant turn (Qwen's raises without one).
const STUB_ASK: &str = "\u{E000}";
const STUB_TURN: &str = "\u{E001}";

/// [`thinking_request`] for a request that follows a generation of hers (`after_generation`): `following` is
/// only what comes after her turn, rendered after the stub turn.
pub(super) fn continuation_request(request: &TextGenerationRequest, following: &[ChatMessage], thinking: bool) -> Result<Value, ChatTurnError> {
    let mut messages = Vec::with_capacity(following.len() + 2);
    messages.push(ChatMessage::text("user", STUB_ASK));
    messages.push(ChatMessage::text("assistant", STUB_TURN));
    messages.extend(following.iter().cloned());
    thinking_request_of(request, &messages, thinking)
}

/// What a continuation's render holds after the stub turn's words: her turn's end (the template's own
/// end-of-turn), then what follows it, ending with the generation prompt. Refused unless the mark is held once.
pub(super) fn tail_of(prompt: &str) -> Result<&str, ChatTurnError> {
    let mut marks = prompt.match_indices(STUB_TURN).map(|(at, _)| at);
    match (marks.next(), marks.next()) {
        (Some(at), None) => Ok(&prompt[at + STUB_TURN.len()..]),
        _ => Err(ChatTurnError::TailUnmarked { found: prompt.match_indices(STUB_TURN).count() }),
    }
}

/// Why a replay arm's lived prefix could not be laid ahead of its turn's tail.
#[derive(Debug, thiserror::Error)]
pub(super) enum OntoUnlaid {
    #[error(transparent)]
    Turn(#[from] ChatTurnError),
    #[error(transparent)]
    Cut(#[from] crate::inference::onto::OntoRefused),
    #[error("this model's vocabulary is not held: {0}")]
    Vocabulary(crate::inference::backends::llamacpp::TurnBlockRefused),
    #[error("the turn seam could not be read in this model's tokens: {0}")]
    Tokens(String),
}

impl From<OntoUnlaid> for continuum_types::ai::inference_error::InferenceError {
    fn from(refused: OntoUnlaid) -> Self {
        Self::Protocol(refused.to_string()) // cold: a replay arm's refusal, once
    }
}

/// What this template lays between a message and a turn of hers (the message's end, then the generation prompt): a
/// continuation that holds no message renders exactly it. A replay arm cuts a turn of hers with the seam that opened it.
pub(super) fn turn_seam(request: &TextGenerationRequest, thinking: bool, render: &dyn Fn(&Value) -> Result<llama::ChatRender, ChatTurnError>) -> Result<String, OntoUnlaid> {
    let seam = render(&continuation_request(request, &[], thinking)?)?;
    Ok(tail_of(seam.prompt())?.into())
}

/// A replay arm's prefix with its cuts (`inference::onto`), each cut turn opened by `seam` ([`turn_seam`]).
pub(super) fn laid_onto(onto: &crate::inference::onto::Onto, seam: &str, backend: &crate::inference::backends::llamacpp::LlamaCppBackend) -> Result<Vec<i32>, OntoUnlaid> {
    let model = backend.vocabulary().map_err(OntoUnlaid::Vocabulary)?.model;
    Ok(onto.laid(&model.tokenize(seam, false, true).map_err(OntoUnlaid::Tokens)?)?)
}

/// What the model wrote, read by her render: the visible text, her reasoning, and her native calls.
pub(super) struct ParsedTurn {
    pub(super) text: String,
    pub(super) reasoning: Option<String>,
    pub(super) tool_calls: Option<Vec<ToolCall>>,
}

/// Native generation output and the effective stop set used to produce it.
pub(super) struct GeneratedTurn<'a> {
    pub(super) written: &'a str,
    pub(super) tokens: usize,
    pub(super) end: GenerationEnd,
    pub(super) stops: &'a [String],
}

impl ParsedTurn {
    /// A turn that kept no text and no call, told apart by counts and by which of the request's stops it ended on: a
    /// stop string firing where her call began, the model ending inside its thinking, or a call the parse dropped
    /// (20 turns from 15:36Z 2026-11-19, text 0, reasoning only). None of what was written is in it: those are her
    /// words, in any room of hers (card dad81e4e).
    pub(super) fn probe_if_empty(&self, output: GeneratedTurn<'_>, request: &TextGenerationRequest) {
        let GeneratedTurn { written, tokens, end, stops } = output;
        if !self.text.is_empty() || self.tool_calls.as_ref().is_some_and(|calls| !calls.is_empty()) {
            return;
        }
        // Diagnostic only: correlate a Qwen function marker with this render's own request.
        // A marker in generated text is never authority to dispatch a call.
        let marker = written.rsplit_once("<function=").and_then(|(_, rest)| rest.split_once('>'))
            .map(|(name, _)| name)
            .filter(|name| !name.is_empty() && name.len() <= 128 && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)));
        let offered = marker.map(|name| request.offered_tools().any(|tool| tool.name == name));
        continuum_base::probe!(
            class = "inference.turn.wrote_nothing",
            persona = ?request.persona_id,
            offered_on_request = ?offered,
            tokens = tokens as u64,
            end = ?end,
            stop_at = ?stops.iter().position(|stop| written.ends_with(stop.as_str())),
            reasoning_chars = ?self.reasoning.as_ref().map(|r| r.chars().count()),
            written_chars = written.chars().count() as u64,
            "a turn ended with no text and no call: whether it named an offered tool, and which of its stops it ended on"
        );
    }
}

/// Parse the finished output with the render that produced its prompt. `end` is why the generation
/// stopped, so a call the output limit cut is typed as cut, never as bad JSON.
pub(super) fn parse_turn(render: llama::ChatRender, said: llama::Said<'_>, end: GenerationEnd) -> Result<ParsedTurn, ChatTurnError> {
    let message = render.finish(said)?;
    let raw = message.calls().map(|call| StreamToolAccum {
        // A template that names no call id (Qwen's) gets one minted here, as llama-server minted one
        // for its /v1 reply: her result must answer an id, and an empty one is refused downstream
        // (the M5 at 6d1396e62f, 06:21-06:26Z: 19 turns refused as mismatched call/result ids).
        id: match call.id {
            "" => format!("call_{}", uuid::Uuid::new_v4().simple()),
            id => id.to_owned(),
        },
        name: call.name.to_owned(),
        arguments: call.arguments.to_owned(),
    });
    let tool_calls = native_tool_calls::assemble(raw, end);
    Ok(ParsedTurn {
        text: message.content().to_owned(),
        reasoning: Some(message.reasoning()).filter(|reasoning| !reasoning.is_empty()).map(str::to_owned),
        tool_calls,
    })
}

/// Whether her turn carries media (an image, audio, or a video the media path refuses): only then
/// does it take the plain template's media path; every other turn renders through her chat render.
pub(super) fn carries_media(request: &TextGenerationRequest) -> bool {
    use continuum_types::ai::types::ContentPart;
    request.messages.iter().any(|message| match &message.content {
        MessageContent::Parts(parts) => parts
            .iter()
            .any(|part| matches!(part, ContentPart::Image { .. } | ContentPart::Audio { .. } | ContentPart::Video { .. })),
        MessageContent::Text(_) => false,
    })
}

/// The response's finish reason: the output limit first, so a turn the cap cut (even mid-call) is
/// reported as cut, never as a finished call; then a tool call; then a stop.
pub(super) fn finish_reason(end: GenerationEnd, called: bool) -> FinishReason {
    match end {
        GenerationEnd::OutputLimit => FinishReason::Length,
        GenerationEnd::Repeated => FinishReason::Repeated,
        _ if called => FinishReason::ToolUse,
        _ => FinishReason::Stop,
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use continuum_types::ai::types::ToolChoice;

    /// A turn recorded live: the request as cognition sent it, and what she wrote after its generation prompt.
    #[derive(serde::Deserialize)]
    pub(in crate::inference::llamacpp_adapter) struct Recorded {
        model_id: String,
        pub(in crate::inference::llamacpp_adapter) request: TextGenerationRequest,
        pub(in crate::inference::llamacpp_adapter) written: String,
    }

    // what this catches: her call read from her text alone. A template's parser matches its markers (`<tool_call>`,
    // `<think>`) by token id since upstream's token-aware parsing (1014775c8); the boundary parsed her decoded text,
    // so every native call came back as content and the text lift kept each object argument as a string (the M5,
    // 2026-12-05: every code/edit refused, `edit_mode` a JSON string). Her recorded turn, rendered by the engine's own
    // request on the registered model, reads as her call with `edit_mode` an object and her reasoning split off.
    /// What a request body offers the template, decoded once by its fields.
    #[derive(Debug, Default, PartialEq, serde::Deserialize)]
    struct Offered {
        tools: Option<serde_json::Value>,
        tail_tools: Option<serde_json::Value>,
        tool_choice: Option<serde_json::Value>,
        json_schema: Option<serde_json::Value>,
    }

    impl Offered {
        fn of(body: &serde_json::Value) -> Self {
            match serde_json::from_value(body.clone()) {
                Ok(offered) => offered,
                Err(refused) => panic!("a request body decodes: {refused}"),
            }
        }
    }

    /// `request` as the engine renders it on `template`: the one place these tests serialize a request for the boundary.
    fn rendered(model: &llama::Model, template: &str, request: &TextGenerationRequest) -> llama::ChatRender {
        match (llama::ChatTemplates::new(model, Some(template)), thinking_request(request, true)) {
            (Ok(templates), Ok(body)) => match templates.render(&body.to_string(), llama::ReasoningFormat::Auto) {
                Ok(render) => render,
                Err(refused) => panic!("the request does not render: {refused:?}"),
            },
            (templates, body) => panic!("templates {:?}, request {:?}", templates.err(), body.err()),
        }
    }

    pub(in crate::inference::llamacpp_adapter) fn recorded() -> Recorded {
        match serde_json::from_str(include_str!("../../../fixtures/chat_turn/2026-12-05-benchy-code-edit.json")) {
            Ok(recorded) => recorded,
            Err(refused) => panic!("the recorded turn does not read: {refused}"),
        }
    }

    #[test]
    fn her_recorded_call_is_read_from_her_ids_on_the_registered_model() {
        let recorded = recorded();
        // Her model's tokenizer and chat template, as fixtures every node and CI runner has: the vendored Qwen3.5
        // vocab (Qwen3.6 shares it) and the template read from the registered Qwen3.6-35B-A3B GGUF (2026-12-06).
        let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
        let model = match llama::Model::load_vocab(&vocab) {
            Ok(model) => model,
            Err(refused) => panic!("{}: {refused}", vocab.display()),
        };
        let render = rendered(&model, include_str!("../../../fixtures/chat_turn/qwen3.6-35b-a3b.chat_template.jinja"), &recorded.request);
        let turn = match model.tokenize(&recorded.written, false, true) {
            Ok(ids) => parse_turn(render, llama::Said::new(&recorded.written, &ids), GenerationEnd::Finished),
            Err(refused) => panic!("her words do not tokenize: {refused}"),
        };
        let Ok(ParsedTurn { text, reasoning, tool_calls: Some(calls) }) = turn else { panic!("no native call read: {:?}", turn.err()) };
        assert!(matches!(calls.as_slice(), [call] if call.name == "code_edit" && call.input["edit_mode"].is_object()), "{calls:?}");
        assert!(reasoning.is_some_and(|reasoning| !reasoning.contains("<tool_call>")) && !text.contains("<tool_call>"), "text {text:?}");
    }

    // what this catches: a call written as text read with every value a string. The text reader
    // (`CallReader`, the floor when an engine reads no call of its own) typed a value by its look,
    // so her `edit_mode` object arrived as a JSON string and the kernel refused every code/edit
    // (the M5, 2026-12-05). Her recorded text, read against the tools her recorded request offered,
    // carries `edit_mode` as the object its schema (`$ref` EditMode) declares and her path as text.
    #[test]
    fn her_recorded_text_call_is_typed_by_the_tools_she_was_offered() {
        let recorded = recorded();
        let calls = crate::ai::json_in_prompt_tools::read_calls(&recorded.written, recorded.request.offered_tools());
        assert!(matches!(calls.as_slice(), [call] if call.name == "code_edit"
            && call.input["edit_mode"]["edits"].is_array()
            && call.input["file_path"] == "core/continuum-core/src/bin/continuum/graceful_stop/mod.rs"), "{calls:?}");
    }

    fn spec(name: &str) -> continuum_types::ai::types::NativeToolSpec {
        continuum_types::ai::types::NativeToolSpec {
            name: name.to_owned(),
            description: format!("{name} does one thing"),
            input_schema: continuum_types::ai::types::ToolInputSchema {
                schema_type: "object".into(),
                properties: json!({}),
                required: None,
                definitions: None,
            },
        }
    }

    // what this catches: the in-process render seeing other messages or tools than serving sends
    // (a second mapping drifting from `wire_messages` / `openai_tools`), or tools rendered for a turn
    // that has none.
    #[test]
    fn her_turn_renders_the_wire_messages_and_tools_serving_sends() {
        let request = TextGenerationRequest {
            system_prompt: Some("be brief".into()),
            tools: Some(vec![spec("code_read")].into()),
            tool_choice: Some(ToolChoice::Mode("auto".into())),
            ..TextGenerationRequest::mint(Vec::new())
        };
        let body = chat_request(&request, &request.messages);
        let expected_messages = json!(wire_messages(&request.messages, Some("be brief"), false, false, LLAMACPP_PROVIDER_ID));
        assert!(matches!(&body, Ok(body) if body["messages"] == expected_messages), "{body:?}");
        assert!(matches!(&body, Ok(body) if body["tools"] == json!(openai_tools(&[spec("code_read")]))), "{body:?}");
        assert!(matches!(&body, Ok(body) if body["tool_choice"] == json!("auto")), "{body:?}");

        let bare = chat_request(&TextGenerationRequest::mint(Vec::new()), &[]);
        assert!(matches!(&bare, Ok(body) if Offered::of(body) == Offered::default()), "{bare:?}");
    }

    // what this catches: a verb added after her head was sent (a held card's `work/review`, a verb she loaded through
    // help) changing one byte of the prompt her engine holds: every token behind it is recomputed (the M5, 2026-12-19
    // 01:18Z: Benchy kept 2,252 of 254,624 tokens when `work/review` joined her tools); or the verb riding the tail
    // read as text, so she cannot call it. On both served templates the prompt with a tail verb is the prompt
    // without it, byte for byte, and her call of that verb reads as a native call only when the tail carries it.
    #[test]
    fn a_tail_verb_is_callable_and_changes_no_byte_her_engine_holds() {
        let recorded = recorded();
        let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
        let model = match llama::Model::load_vocab(&vocab) {
            Ok(model) => model,
            Err(refused) => panic!("{}: {refused}", vocab.display()),
        };
        let mut with_tail = self::recorded().request;
        with_tail.tail_tools = Some(vec![spec("late_verb")].into());
        let written = "<tool_call>\n<function=late_verb>\n</function>\n</tool_call>";
        let ids = match model.tokenize(written, false, true) {
            Ok(ids) => ids,
            Err(refused) => panic!("her call does not tokenize: {refused}"),
        };
        for template in [
            include_str!("../../../fixtures/chat_turn/qwen3.6-35b-a3b.chat_template.jinja"),
            include_str!("../../../fixtures/chat_turn/qwen4-35b-a3b.chat_template.jinja"),
        ] {
            let (plain, tailed) = (rendered(&model, template, &recorded.request), rendered(&model, template, &with_tail));
            assert!(!plain.prompt().contains("late_verb"), "the recorded request already names the verb");
            assert_eq!(plain.prompt(), tailed.prompt(), "a tail verb changed the prompt her engine holds");
            let called = |render| match parse_turn(render, llama::Said::new(written, &ids), GenerationEnd::Finished) {
                Ok(turn) => turn.tool_calls.is_some_and(|calls| matches!(calls.as_slice(), [call] if call.name == "late_verb")),
                Err(_) => false,
            };
            assert!(called(tailed), "the verb her tail carries did not read as her call");
            assert!(!called(plain), "a verb no tool list carries read as a call");
        }
    }

    // what this catches: a caller's JSON schema refused (the M5 and the 5090, 2026-11-21: every dream
    // review pass refused FormatUnenforceable) or dropped, while the template already turns one into
    // the turn's grammar. The schema reaches the render whole; a request without one carries none.
    #[test]
    fn a_json_schema_reaches_her_template_whole() {
        let schema = json!({"type": "object", "properties": {"lesson": {"type": "string"}}, "required": ["lesson"]});
        let request = TextGenerationRequest {
            response_format: Some(continuum_types::ai::types::ResponseFormat::JsonSchema {
                json_schema: continuum_types::ai::types::JsonSchemaFormat { name: "lesson".into(), schema: schema.clone() },
            }),
            ..TextGenerationRequest::mint(Vec::new())
        };
        assert!(matches!(chat_request(&request, &request.messages), Ok(body) if body["json_schema"] == schema));
        assert!(matches!(chat_request(&TextGenerationRequest::mint(Vec::new()), &[]), Ok(body) if Offered::of(&body).json_schema.is_none()));
    }

    // what this catches: refusing a named call, widening it to any function or sending the internal mode to llama.
    #[test]
    fn forced_choices_reach_the_native_template() {
        let mut request = TextGenerationRequest {
            tools: Some(vec![spec("list"), spec("code_read")].into()),
            tool_choice: Some(ToolChoice::Specific { name: "code_read".into() }),
            ..TextGenerationRequest::mint(Vec::new())
        };
        let named = json!({"type": "function", "function": {"name": "code_read"}});
        assert!(matches!(chat_request(&request, &[]), Ok(body) if Offered::of(&body).tool_choice.as_ref() == Some(&named)));
        request.tail_tools = Some(vec![spec("write")]);
        for (mode, expected) in [("any", "required"), ("auto", "auto"), ("none", "none")] {
            request.tool_choice = Some(ToolChoice::Mode(mode.into()));
            let Ok(body) = chat_request(&request, &[]) else { panic!("test: valid {mode} choice refused") };
            let offered = Offered::of(&body);
            assert_eq!(offered.tool_choice, Some(json!(expected)));
            assert_eq!(offered.tools.is_some(), mode != "none");
            assert_eq!(offered.tail_tools.is_some(), mode != "none");
        }
    }

    // what this catches (Codex on #6145): a turn the output limit cut reported as a finished call or
    // a stop (unconditionally ToolUse/Stop), so a truncated call is retried as if complete.
    #[test]
    fn a_cut_turn_reports_its_length_even_mid_call() {
        assert!(matches!(finish_reason(GenerationEnd::OutputLimit, true), FinishReason::Length));
        assert!(matches!(finish_reason(GenerationEnd::OutputLimit, false), FinishReason::Length));
        assert!(matches!(finish_reason(GenerationEnd::Finished, true), FinishReason::ToolUse));
        assert!(matches!(finish_reason(GenerationEnd::Finished, false), FinishReason::Stop));
    }

    // what this catches (Codex on #6145): a text turn paying to build the plain template's messages
    // and media it discards, or a media turn (video included, which the media path refuses) taking
    // the chat render.
    #[test]
    fn only_a_turn_with_media_takes_the_media_path() {
        use continuum_types::ai::types::ContentPart;
        let turn = |content: MessageContent| TextGenerationRequest {
            messages: vec![ChatMessage { role: "user".into(), content, name: None, generated: None  }],
            ..TextGenerationRequest::mint(Vec::new())
        };
        assert!(!carries_media(&turn(MessageContent::Text("hello".into()))));
        assert!(!carries_media(&turn(MessageContent::Parts(vec![ContentPart::Text { text: "hello".into() }]))));
        let video = continuum_types::ai::types::VideoInput { url: None, base64: None, mime_type: None };
        assert!(carries_media(&turn(MessageContent::Parts(vec![ContentPart::Video { video }]))));
    }

    // what this catches: a continuation's tail cut anywhere but right after the stub turn's words, so her turn's
    // end is held twice or never at the seam; and a render holding the mark twice (or not at all) used anyway.
    #[test]
    fn a_continuations_tail_opens_where_the_stub_turns_words_end() {
        let rendered = format!("<|im_start|>user\n{STUB_ASK}<|im_end|>\n<|im_start|>assistant\n{STUB_TURN}<|im_end|>\n<|im_start|>user\nnew<|im_end|>\n<|im_start|>assistant\n");
        assert_eq!(tail_of(&rendered).expect("test: one mark"), "<|im_end|>\n<|im_start|>user\nnew<|im_end|>\n<|im_start|>assistant\n");
        assert!(matches!(tail_of("no mark"), Err(ChatTurnError::TailUnmarked { found: 0 })));
        assert!(matches!(tail_of(&format!("{STUB_TURN}{STUB_TURN}")), Err(ChatTurnError::TailUnmarked { found: 2 })));
    }
}
