//! The chat boundary without a model: a content-only render, its parse and its refusals. Her turn on a real
//! template is replayed on the registered model, in the engine (`llamacpp_adapter::chat_turn`).

use super::*;

// what this catches: the parse boundary itself (shim linked, the session's parser used, the message handed back
// through views and freed). Plain content under the content-only format comes back as content.
#[test]
fn content_only_output_parses_to_its_content() {
    let parsed = ChatRender::content_only().and_then(|render| render.finish(Said::new("hello there", &[])));
    assert!(matches!(&parsed, Ok(message) if message.content() == "hello there" && message.calls().count() == 0), "{:?}", parsed.err());
}

// what this catches: text with an interior NUL truncating what is parsed (it crosses by length).
#[test]
fn text_crosses_by_length_not_terminator() {
    let parsed = ChatRender::content_only().and_then(|render| render.finish(Said::new("a\0b", &[])));
    assert!(matches!(&parsed, Ok(message) if message.content() == "a\0b"), "{:?}", parsed.err());
}

/// An OpenAI tool with no parameters.
fn tool(name: &str) -> String {
    format!(r#"{{"type":"function","function":{{"name":"{name}","description":"{name} does one thing","parameters":{{"type":"object","properties":{{}}}}}}}}"#)
}

/// A turn's tools and whether its template thinks.
struct Offer<'t> {
    head: &'t [String],
    tail: &'t [String],
    thinking: bool,
}

/// How far the sampler of `request`'s render on the served Qwen4 template admits her writing `written`: `Ok` when
/// every token is admitted, else the index of the first token refused and the stage's words.
fn admits_writing(model: &Model, request: &str, written: &str) -> Result<(), (usize, String)> {
    let template = include_str!("../../../../continuum-engine/fixtures/chat_turn/qwen4-35b-a3b.chat_template.jinja");
    let knobs = SamplingKnobs { temperature: 0.0, top_k: 0, top_p: 1.0, repeat_penalty: 1.0 };
    let sampler = ChatTemplates::new(model, Some(template))
        .and_then(|templates| templates.render(request, ReasoningFormat::Auto))
        .and_then(|render| render.sampler(model, knobs, None));
    let mut sampler = match sampler {
        Ok(sampler) => sampler,
        Err(refused) => panic!("no sampler for the request: {refused:?}"),
    };
    let ids = match model.tokenize(written, false, true) {
        Ok(ids) => ids,
        Err(refused) => panic!("her writing does not tokenize: {refused}"),
    };
    ids.iter().enumerate().try_for_each(|(at, id)| sampler.accept(*id).map_err(|refused| (at, format!("{refused:?}"))))
}

/// How far the sampler of `offer`'s render admits her writing a call of `verb`.
fn admits(model: &Model, offer: Offer<'_>, verb: &str) -> Result<(), (usize, String)> {
    let Offer { head, tail, thinking } = offer;
    let request = format!(
        r#"{{"messages":[{{"role":"user","content":"review it"}}],"tools":[{}],"tail_tools":[{}],"tool_choice":"auto","enable_thinking":{thinking}}}"#,
        head.join(","),
        tail.join(","),
    );
    let closed = if thinking { "</think>\n\n" } else { "" };
    admits_writing(model, &request, &format!("{closed}<tool_call>\n<function={verb}>\n</function>\n</tool_call>"))
}

/// The registered vocabulary every sampler validator here runs on.
fn qwen_vocab() -> Model {
    let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
    match Model::load_vocab(&vocab) {
        Ok(model) => model,
        Err(refused) => panic!("{}: {refused}", vocab.display()),
    }
}

// what this catches (the M5, 2026-12-24, Qwen4-35B-A3B through the gateway): a caller that REQUIRES a tool call
// getting prose instead. The grammar allowed unbounded text before a required call, so 2 of 4 `required` requests
// answered "Hello! How can I help..." until their token limit and returned 200 with no call (one after 1,500
// tokens). Under `required` and under a named function, with her thinking closed by the template and by her own
// tag, the first thing she may write after her reasoning is a call: prose is refused at its first token, a named
// choice refuses the other tool, and `auto` still admits prose (the control: without it a grammar that refuses
// everything passes).
#[test]
fn a_required_call_admits_no_prose_before_it() {
    let model = qwen_vocab();
    let tools = [tool("get_weather"), tool("record_mass")].join(",");
    let call = |verb: &str| format!("<tool_call>\n<function={verb}>\n</function>\n</tool_call>");
    for thinking in [false, true] {
        let closed = if thinking { "</think>\n\n" } else { "" };
        let asked = |choice: &str| format!(r#"{{"messages":[{{"role":"user","content":"say hello"}}],"tools":[{tools}],"tool_choice":{choice},"enable_thinking":{thinking}}}"#);
        let said = |choice: &str, written: &str| admits_writing(&model, &asked(choice), &format!("{closed}{written}"));
        let named = r#"{"type":"function","function":{"name":"record_mass"}}"#;

        assert_eq!(said(r#""auto""#, "Hello! How can I help you today?"), Ok(()), "auto admits prose, thinking {thinking}");
        for (choice, why) in [(r#""required""#, "required"), (named, "named")] {
            assert_eq!(said(choice, &call("record_mass")), Ok(()), "{why}: the call itself, thinking {thinking}");
            let prose = said(choice, "Hello! How can I help you today?");
            assert_eq!(prose.as_ref().map_err(|(at, _)| *at), Err(closed_len(&model, closed)), "{why}: prose must be refused at its first token, thinking {thinking}: {prose:?}");
        }
        assert_eq!(said(r#""required""#, &call("get_weather")), Ok(()), "required leaves every offered tool selectable, thinking {thinking}");
        assert!(said(named, &call("get_weather")).is_err(), "a named choice admitted the other tool, thinking {thinking}");
    }
}

/// How many tokens her own closing of her thinking takes: where prose after it begins.
fn closed_len(model: &Model, closed: &str) -> usize {
    match model.tokenize(closed, false, true) {
        Ok(ids) => ids.len(),
        Err(refused) => panic!("the closing tag does not tokenize: {refused}"),
    }
}

// what this catches: a verb her tail carries that the turn's sampler will not let her call. The M5, 2026-12-19
// 04:59Z, bc9c52ad0d: 17 turns of four minds carried tail verbs, the parser read no call of one, and Benchy's
// output named `work_review` ten times in a turn whose one call was a head verb; the parser reading a tail call
// (`chat_turn`'s replay) says nothing of whether the grammar admits one. On the served Qwen4 template, 32 head
// verbs and one in the tail, with her thinking closed by the template and by her own tag: the same call is
// admitted token for token whether its verb is in the head or the tail, and a verb no list carries is refused
// (the control: without it an unconstrained grammar passes everything).
#[test]
fn the_sampler_admits_a_tail_verbs_call_as_it_does_a_head_verbs() {
    let model = qwen_vocab();
    let head: Vec<String> = (0..32).map(|at| tool(&format!("head_verb_{at}"))).collect();
    let with_review: Vec<String> = head.iter().cloned().chain([tool("work_review")]).collect();
    let tail = [tool("work_review")];
    for thinking in [false, true] {
        assert_eq!(admits(&model, Offer { head: &with_review, tail: &[], thinking }, "work_review"), Ok(()), "a head verb's call, thinking {thinking}");
        assert_eq!(admits(&model, Offer { head: &head, tail: &tail, thinking }, "work_review"), Ok(()), "a tail verb's call, thinking {thinking}");
        assert_eq!(admits(&model, Offer { head: &head, tail: &tail, thinking }, "head_verb_7"), Ok(()), "a head verb's call beside a tail, thinking {thinking}");
        let undeclared = admits(&model, Offer { head: &head, tail: &tail, thinking }, "work_revoke");
        assert!(undeclared.is_err(), "a verb no list carries was admitted: the grammar constrains nothing, thinking {thinking}");
    }
}

// what this catches: card 5a8d3276. Soren's qwen3.5-4b-code-forged GGUF carries no tokenizer.chat_template; `ChatTemplates::new(model, None)`
// took upstream's default chatml, which renders no reasoning and no tools — his reasoning reached #general as plain text and his calls never
// parsed (chat_said 9d2d4c883f, 2026-12-12 02:43Z). The owner of the chat format refuses a model with no format of its own instead.
#[test]
fn a_model_with_no_chat_template_is_refused_not_served_by_a_default_format() {
    let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-mpt.gguf");
    let model = match Model::load_vocab(&vocab) {
        Ok(model) => model,
        Err(refused) => panic!("{}: {refused}", vocab.display()),
    };
    assert!(!model.has_chat_format(), "the fixture must carry no chat format of its own for this refusal to mean anything");
    let refused = ChatTemplates::new(&model, None);
    match &refused {
        Err(refusal) => assert_eq!(refusal.step, "init", "{}", refusal.message),
        Ok(_) => panic!("a model with no chat format of its own was served by a default format"),
    }
}

// what this catches: the same hole one layer down — `render_chat`'s `None` template passed NULL to llama.cpp and got chatml back. The pure path
// refuses too; a caller holding no template answers the refusal, it never picks a format.
#[test]
fn render_chat_refuses_a_missing_template_instead_of_defaulting_to_chatml() {
    let messages = [crate::ChatMsg { role: "user".to_string(), content: "review it".to_string() }];
    let refused = crate::render_chat(None, &messages, true);
    assert!(refused.as_ref().is_err_and(|message| message.contains("no chat template")), "{refused:?}");
}
