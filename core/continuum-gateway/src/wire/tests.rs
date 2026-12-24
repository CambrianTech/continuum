//! Each format round-trips an agent's tool-using turn, whole and streamed.
#![cfg(test)]
use super::anthropic::Anthropic;
use super::chat::Chat;
use super::responses::Responses;
use super::*;
use continuum_engine::ai::{MessageContent, ToolCall, ToolChoice, UsageMetrics};
use serde_json::json;

impl Frame {
    fn json(&self) -> Value {
        serde_json::from_str(&self.data).expect("test: a JSON frame")
    }
}

/// An answer that says a word and calls one tool.
fn tool_answer() -> TextGenerationResponse {
    TextGenerationResponse {
        text: "Reading it.".into(),
        finish_reason: FinishReason::ToolUse,
        model: "qwen".into(),
        provider: "local".into(),
        usage: UsageMetrics { input_tokens: 120, output_tokens: 9, total_tokens: 129, estimated_cost: None },
        response_time_ms: 0,
        request_id: continuum_engine::ai::RequestId::mint(),
        content: None,
        tool_calls: Some(vec![ToolCall { id: "call_1".into(), name: "read_file".into(), input: json!({"path": "a.rs"}) }]),
        reasoning: None,
        routing: None,
        error: None,
        timing: None,
        generated: None,
    }
}

fn parts(m: &continuum_engine::ai::ChatMessage) -> &[ContentPart] {
    match &m.content {
        MessageContent::Parts(parts) => parts,
        MessageContent::Text(_) => panic!("test: expected parts in {m:?}"),
    }
}

// what this catches: Claude Code's tools and tool results reaching the engine as text, or a
// tool call coming back without its id (Claude Code then cannot answer it).
#[test]
fn anthropic_carries_tools_both_ways_and_streams_blocks_in_order() {
    let call = Anthropic::decode(json!({
        "model": "qwen", "max_tokens": 512, "stream": true,
        "system": [{"type": "text", "text": "You are a coder."}],
        "tools": [{"name": "read_file", "description": "Read", "input_schema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}],
        "messages": [
            {"role": "user", "content": "open a.rs"},
            {"role": "system", "content": [{"type": "text", "text": "SessionStart hook context"}]},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "call_0", "name": "read_file", "input": {"path": "b.rs"}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "call_0", "content": [{"type": "text", "text": "fn b() {}"}]}]},
        ],
    }))
    .expect("test: decodes");
    assert!(call.stream);
    assert_eq!(call.request.system_prompt.as_deref(), Some("You are a coder."));
    assert_eq!(call.request.tools.as_ref().map(|t| t[0].input_schema.required.clone()), Some(Some(vec!["path".to_string()])));
    assert_eq!(call.request.messages[1].role, "user", "Claude Code's mid-list system message is not sent as system");
    assert!(matches!(&parts(&call.request.messages[2])[0], ContentPart::ToolUse { id, .. } if id == "call_0"));
    assert!(matches!(&parts(&call.request.messages[3])[0], ContentPart::ToolResult { content, .. } if content == "fn b() {}"));

    let whole = Anthropic::answer(&tool_answer(), Finish::ToolUse, "msg_1");
    assert_eq!(whole["stop_reason"], "tool_use");
    assert_eq!(whole["content"][1]["id"], "call_1");

    let mut s = Anthropic::streamer("qwen", "msg_1");
    let mut frames = s.opened();
    frames.extend(s.chunk(&GenerationChunk::Reasoning("hmm".into())));
    frames.extend(s.chunk(&GenerationChunk::Token("Reading".into())));
    frames.extend(s.chunk(&GenerationChunk::Token(" it.".into())));
    frames.extend(s.finished(&tool_answer(), Finish::ToolUse));
    let names: Vec<_> = frames.iter().map(|f| f.name.clone().expect("test: named")).collect();
    assert_eq!(names, [
        "message_start",
        "content_block_start", "content_block_delta", "content_block_stop", // thinking, index 0
        "content_block_start", "content_block_delta", "content_block_delta", "content_block_stop", // text, index 1
        "content_block_start", "content_block_delta", "content_block_stop", // tool_use, index 2
        "message_delta", "message_stop",
    ]);
    assert_eq!(frames[4].json()["index"], 1);
    assert_eq!(frames[8].json()["content_block"]["id"], "call_1");
    assert_eq!(frames[11].json()["delta"]["stop_reason"], "tool_use");
}

// what this catches: a mid-conversation system message reaching a template that rejects it,
// tool-call arguments left as a string, and a stream that never terminates.
#[test]
fn chat_completions_keeps_one_leading_system_and_ends_its_stream() {
    let call = Chat::decode(json!({
        "model": "qwen",
        "messages": [
            {"role": "system", "content": "Be terse."},
            {"role": "user", "content": "go"},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "call_0", "type": "function", "function": {"name": "ls", "arguments": "{\"dir\":\".\"}"}}]},
            {"role": "tool", "tool_call_id": "call_0", "content": "a.rs"},
            {"role": "system", "content": "Budget: 10 steps left."},
        ],
        "tools": [{"type": "function", "function": {"name": "ls", "parameters": {"type": "object", "properties": {"dir": {"type": "string"}}}}}],
        "tool_choice": "required",
    }))
    .expect("test: decodes");
    assert_eq!(call.request.system_prompt.as_deref(), Some("Be terse."));
    assert!(matches!(&parts(&call.request.messages[1])[0], ContentPart::ToolUse { input, .. } if input["dir"] == "."));
    assert!(matches!(&parts(&call.request.messages[2])[0], ContentPart::ToolResult { tool_use_id, .. } if tool_use_id == "call_0"));
    assert_eq!(call.request.messages[3].role, "user", "a later system message is not sent as system");
    assert!(matches!(&call.request.tool_choice, Some(ToolChoice::Mode(m)) if m == "any"));

    let whole = Chat::answer(&tool_answer(), Finish::ToolUse, "chatcmpl_1");
    assert_eq!(whole["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(whole["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"], "{\"path\":\"a.rs\"}");

    let mut s = Chat::streamer("qwen", "chatcmpl_1");
    let mut frames = s.opened();
    frames.extend(s.chunk(&GenerationChunk::Token("Reading it.".into())));
    frames.extend(s.finished(&tool_answer(), Finish::ToolUse));
    assert_eq!(frames.last(), Some(&Frame::done()));
    assert_eq!(frames[2].json()["choices"][0]["delta"]["tool_calls"][0]["index"], 0);
    assert_eq!(frames[3].json()["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(frames[4].json()["usage"]["prompt_tokens"], 120);
}

// what this catches: Grok Build's and Codex's items mis-grouped (two calls as two assistant
// turns), a stale `previous_response_id` answered without its history, and an event stream
// whose sequence numbers skip or that never completes.
#[test]
fn responses_groups_items_refuses_missing_state_and_numbers_its_events() {
    let refused = Responses::decode(json!({"model": "qwen", "input": "hi", "previous_response_id": "resp_9"}));
    assert!(refused.is_err(), "no session memory yet: refuse, never answer without history");

    let call = Responses::decode(json!({
        "model": "qwen", "instructions": "You are Grok.", "stream": true,
        "input": [
            {"type": "message", "role": "developer", "content": [{"type": "input_text", "text": "Sandbox: workspace-write."}]},
            {"role": "user", "content": [{"type": "input_text", "text": "fix it"}]},
            {"type": "function_call", "call_id": "c1", "name": "read", "arguments": "{\"p\":\"a\"}"},
            {"type": "function_call", "call_id": "c2", "name": "read", "arguments": "{\"p\":\"b\"}"},
            {"type": "function_call_output", "call_id": "c1", "output": "A"},
            {"type": "function_call_output", "call_id": "c2", "output": "B"},
            {"type": "reasoning", "summary": []},
        ],
        "tools": [{"type": "function", "name": "read", "parameters": {"type": "object", "properties": {"p": {"type": "string"}}}}],
    }))
    .expect("test: decodes");
    assert_eq!(call.request.system_prompt.as_deref(), Some("You are Grok.\n\nSandbox: workspace-write."), "a leading developer item joins the instructions");
    assert_eq!(call.request.messages.len(), 4, "user, one assistant turn with both calls, two tool replies");
    assert_eq!(parts(&call.request.messages[1]).len(), 2);
    assert_eq!(call.request.tools.as_deref().map(<[_]>::len), Some(1));

    let mut s = Responses::streamer("qwen", "resp_1");
    let mut frames = s.opened();
    frames.extend(s.chunk(&GenerationChunk::Token("Reading".into())));
    frames.extend(s.chunk(&GenerationChunk::Token(" it.".into())));
    frames.extend(s.finished(&tool_answer(), Finish::ToolUse));
    let sequence: Vec<u64> = frames.iter().map(|f| f.json()["sequence_number"].as_u64().expect("test: numbered")).collect();
    assert_eq!(sequence, (0..frames.len() as u64).collect::<Vec<_>>());
    let last = frames.last().expect("test: frames").json();
    assert_eq!(last["type"], "response.completed");
    assert_eq!(last["response"]["output"][0]["content"][0]["text"], "Reading it.");
    assert_eq!(last["response"]["output"][1]["call_id"], "call_1");
}

/// Decode `body` in each format with `fields` merged in; every one must refuse.
fn refused_by_every_format(fields: Value) -> Vec<String> {
    let merge = |mut body: Value| {
        for (key, value) in fields.as_object().expect("test: fields are an object") {
            body[key] = value.clone();
        }
        body
    };
    let anthropic = merge(json!({"model": "qwen", "max_tokens": 64, "messages": [{"role": "user", "content": "go"}]}));
    let chat = merge(json!({"model": "qwen", "messages": [{"role": "user", "content": "go"}]}));
    let responses = merge(json!({"model": "qwen", "input": "go"}));
    [
        Anthropic::decode(anthropic).err().map(|BadRequest(why)| why),
        Chat::decode(chat).err().map(|BadRequest(why)| why),
        Responses::decode(responses).err().map(|BadRequest(why)| why),
    ]
    .into_iter()
    .map(|why| why.unwrap_or_else(|| panic!("test: {fields} must refuse in every format")))
    .collect()
}

// what this catches: a malformed tool entry filtered out of the list (`filter_map`), so the
// model runs without a tool the agent declared and the agent never learns why. Decode is the
// first step of `server::serve`, so a refusal here is before selection and generation.
#[test]
fn a_malformed_tool_entry_refuses_the_call_in_every_format() {
    let anthropic = Anthropic::decode(json!({"model": "qwen", "max_tokens": 64, "messages": [{"role": "user", "content": "go"}],
        "tools": [{"name": "ls", "input_schema": {"type": "object"}}, {"description": "no name", "input_schema": {"type": "object"}}]}));
    let chat = Chat::decode(json!({"model": "qwen", "messages": [{"role": "user", "content": "go"}],
        "tools": [{"type": "function", "function": {"name": "ls", "parameters": {"type": "object", "required": ["dir", 7]}}}]}));
    let responses = Responses::decode(json!({"model": "qwen", "input": "go",
        "tools": [{"type": "function", "name": "ls", "parameters": "not a schema"}]}));
    for (format, outcome) in [("anthropic", anthropic), ("chat", chat), ("responses", responses)] {
        let Err(BadRequest(why)) = outcome else { panic!("test: {format} must refuse a malformed tool") };
        assert!(why.starts_with("`tools["), "{format} names the entry: {why}");
    }
    let whys = refused_by_every_format(json!({"tools": {"name": "ls"}}));
    assert!(whys.iter().all(|why| why.contains("must be an array")), "{whys:?}");
}

// what this catches: a provider built-in tool (web search, a server tool) silently dropped,
// so the agent expects a capability the model was never shown.
#[test]
fn an_unsupported_tool_type_refuses_the_call() {
    let anthropic = Anthropic::decode(json!({"model": "qwen", "max_tokens": 64, "messages": [{"role": "user", "content": "go"}],
        "tools": [{"type": "web_search_20250305", "name": "web_search"}]}));
    let chat = Chat::decode(json!({"model": "qwen", "messages": [{"role": "user", "content": "go"}],
        "tools": [{"type": "custom", "custom": {"name": "apply_patch"}}]}));
    let responses = Responses::decode(json!({"model": "qwen", "input": "go", "tools": [{"type": "web_search"}]}));
    for (format, outcome) in [("anthropic", anthropic), ("chat", chat), ("responses", responses)] {
        let Err(BadRequest(why)) = outcome else { panic!("test: {format} must refuse an unserved tool type") };
        assert!(why.contains("does not serve"), "{format} says why: {why}");
    }
}

// what this catches: `u64 as u32` wrapping a token limit (4294967296 became 0, 4294967297
// became 1) and a zero limit reaching the engine.
#[test]
fn an_out_of_range_token_limit_refuses_the_call() {
    for limit in [json!(4_294_967_296u64), json!(0), json!(-1), json!(1.5), json!("64")] {
        let anthropic = Anthropic::decode(json!({"model": "qwen", "max_tokens": limit, "messages": [{"role": "user", "content": "go"}]}));
        let chat = Chat::decode(json!({"model": "qwen", "max_completion_tokens": limit, "messages": [{"role": "user", "content": "go"}]}));
        let older = Chat::decode(json!({"model": "qwen", "max_completion_tokens": 64, "max_tokens": limit, "messages": [{"role": "user", "content": "go"}]}));
        let responses = Responses::decode(json!({"model": "qwen", "max_output_tokens": limit, "input": "go"}));
        for (format, outcome) in [("anthropic", anthropic), ("chat", chat), ("chat max_tokens", older), ("responses", responses)] {
            assert!(outcome.is_err(), "{format} must refuse a token limit of {limit}");
        }
    }
    let largest = Chat::decode(json!({"model": "qwen", "max_tokens": u32::MAX, "messages": [{"role": "user", "content": "go"}]}));
    assert_eq!(largest.expect("test: the largest u32 is a limit").request.max_tokens, Some(u32::MAX));
}

// what this catches: a stop sequence that is not a string dropped from the list, so the
// answer runs past where the agent asked it to stop; and other sampling fields of the wrong
// type or range ignored instead of refused.
#[test]
fn malformed_sampling_refuses_the_call() {
    let whys = refused_by_every_format(json!({"stop": ["END", 7]}));
    assert!(whys.iter().all(|why| why.contains("`stop[1]`")), "{whys:?}");
    refused_by_every_format(json!({"stop_sequences": {"END": true}}));
    refused_by_every_format(json!({"temperature": "warm"}));
    refused_by_every_format(json!({"top_p": 1.5}));
    refused_by_every_format(json!({"stream": "yes"}));
    let call = Chat::decode(json!({"model": "qwen", "stop": ["END", "STOP"], "messages": [{"role": "user", "content": "go"}]}));
    assert_eq!(call.expect("test: decodes").request.stop_sequences, Some(vec!["END".to_string(), "STOP".to_string()]));
}

// what this catches (#5638 on the gateway): a stream that ended without a finish reason, or an
// engine error, presented to an agent as a finished answer (`end_turn` / `stop`). Neither is a
// finish: the call fails with why, and only reported finishes map to a wire stop.
#[test]
fn only_a_finish_the_engine_reported_is_an_answer() {
    let with = |finish_reason| TextGenerationResponse { finish_reason, tool_calls: None, ..tool_answer() };
    assert!(Finish::reported(&with(FinishReason::Unreported)).is_err(), "no finish reason is not a stop");
    assert!(Finish::reported(&with(FinishReason::Error)).is_err(), "an engine error is not a stop");
    for (reason, finish, chat, anthropic) in [
        (FinishReason::Stop, Finish::Stop, "stop", "end_turn"),
        (FinishReason::Length, Finish::Length, "length", "max_tokens"),
    ] {
        let response = with(reason);
        assert_eq!(Finish::reported(&response), Ok(finish));
        assert_eq!(Chat::answer(&response, finish, "c")["choices"][0]["finish_reason"], chat);
        assert_eq!(Anthropic::answer(&response, finish, "m")["stop_reason"], anthropic);
    }
}

// what this catches: absent timing becomes a false cache miss. A measured
// cold start must remain distinguishable in every protocol.
#[test]
fn cache_usage_keeps_the_difference_between_unknown_cold_and_reused() {
    for cached in [None, Some(0), Some(93)] {
        let mut answer = tool_answer();
        answer.timing = cached.map(|cached_tokens| continuum_engine::ai::types::GenerationTiming {
            cached_tokens,
            prefill_tokens: 120 - cached_tokens,
            ..Default::default()
        });
        let msg = Anthropic::answer(&answer, Finish::ToolUse, "msg_1");
        let chat = Chat::answer(&answer, Finish::ToolUse, "chatcmpl_1");
        let response = Responses::answer(&answer, Finish::ToolUse, "resp_1");
        let expected = cached.map(|n| json!(n));
        assert_eq!(msg.pointer("/usage/cache_read_input_tokens"), expected.as_ref());
        assert_eq!(chat.pointer("/usage/prompt_tokens_details/cached_tokens"), expected.as_ref());
        assert_eq!(response.pointer("/usage/input_tokens_details/cached_tokens"), expected.as_ref());
        if let Some(n) = cached {
            assert_eq!(msg["usage"]["input_tokens"], 120 - n);
        }
    }
}

// what this catches: an impossible choice reaching the engine as a 502 or silently becoming auto.
#[test]
fn forced_calls_require_an_unambiguous_target() {
    let tool = json!({"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}});
    let named = |name: &str| json!({"type": "function", "function": {"name": name}});
    let decode = |tools: Value, choice: Value| {
        Chat::decode(json!({
            "model": "qwen", "messages": [{"role": "user", "content": "go"}],
            "tools": tools, "tool_choice": choice,
        }))
    };
    assert!(decode(json!([]), json!("required")).is_err());
    assert!(decode(json!([tool, tool]), named("read")).is_err());
    assert!(decode(json!([tool]), named("read")).is_ok());
    assert!(decode(json!([tool]), named("unknown")).is_err());
}

#[test]
fn chat_carries_the_clients_thinking_choice() {
    use continuum_engine::ai::types::{Think, ThinkBudget};
    for stream in [false, true] {
        let body = json!({"model":"m","messages":[{"role":"user","content":"hi"}],"stream":stream});
        for (value, expected) in [(json!(false), Think::Budget(ThinkBudget(0))), (json!(true), Think::ModelDefault), (Value::Null, Think::ModelDefault)] {
            let mut request = body.clone();
            request["chat_template_kwargs"] = json!({"enable_thinking":value});
            let call = Chat::decode(request).expect("valid thinking option");
            assert_eq!(call.terms.think, expected);
            assert_eq!(call.stream, stream);
        }
        assert_eq!(Chat::decode(body.clone()).expect("default").terms.think, Think::ModelDefault);
        for invalid in [json!(false), json!({"enable_thinking":"false"}), json!({"enable_thinking":0})] {
            let mut request = body.clone();
            request["chat_template_kwargs"] = invalid;
            assert!(Chat::decode(request).is_err());
        }
    }
}
