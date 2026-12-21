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

/// How far the sampler of `offer`'s render admits her writing a call of `verb`: `Ok` when every token is admitted,
/// else the index of the first token refused and the stage's words.
fn admits(model: &Model, offer: Offer<'_>, verb: &str) -> Result<(), (usize, String)> {
    let Offer { head, tail, thinking } = offer;
    let template = include_str!("../../../../continuum-engine/fixtures/chat_turn/qwen4-35b-a3b.chat_template.jinja");
    let request = format!(
        r#"{{"messages":[{{"role":"user","content":"review it"}}],"tools":[{}],"tail_tools":[{}],"tool_choice":"auto","enable_thinking":{thinking}}}"#,
        head.join(","),
        tail.join(","),
    );
    let knobs = SamplingKnobs { temperature: 0.0, top_k: 0, top_p: 1.0, repeat_penalty: 1.0 };
    let sampler = ChatTemplates::new(model, Some(template))
        .and_then(|templates| templates.render(&request, ReasoningFormat::Auto))
        .and_then(|render| render.sampler(model, knobs, None));
    let mut sampler = match sampler {
        Ok(sampler) => sampler,
        Err(refused) => panic!("no sampler for the request: {refused:?}"),
    };
    let closed = if thinking { "</think>\n\n" } else { "" };
    let written = format!("{closed}<tool_call>\n<function={verb}>\n</function>\n</tool_call>");
    let ids = match model.tokenize(&written, false, true) {
        Ok(ids) => ids,
        Err(refused) => panic!("her call does not tokenize: {refused}"),
    };
    ids.iter().enumerate().try_for_each(|(at, id)| sampler.accept(*id).map_err(|refused| (at, format!("{refused:?}"))))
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
    let vocab = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models/ggml-vocab-qwen35.gguf");
    let model = match Model::load_vocab(&vocab) {
        Ok(model) => model,
        Err(refused) => panic!("{}: {refused}", vocab.display()),
    };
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
