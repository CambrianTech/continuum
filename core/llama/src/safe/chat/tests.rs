//! The chat boundary without a model: a content-only render, its parse and its refusals.

use super::*;

// what this catches: the parse boundary itself (shim linked, the render's native parser used, the
// string handed back and freed). Plain content under the content-only format comes back as content.
#[test]
fn content_only_output_parses_to_its_content() {
    let render = ChatRender::content_only();
    let parsed = render.and_then(|render| render.parse("hello there", &[], false));
    assert!(matches!(&parsed, Ok(json) if json.contains(r#""content":"hello there""#)), "{parsed:?}");
}

// what this catches: a streamed update re-sending the whole render (Codex on #6142). The same
// render parses an unfinished stream and then its completion, holding nothing but the handle.
#[test]
fn one_render_parses_each_streamed_update() {
    let Ok(render) = ChatRender::content_only() else { panic!("content-only render refused") };
    let partial = render.parse("hel", &[], true);
    let whole = render.parse("hello", &[], false);
    assert!(matches!(&partial, Ok(json) if json.contains(r#""content":"hel""#)), "{partial:?}");
    assert!(matches!(&whole, Ok(json) if json.contains(r#""content":"hello""#)), "{whole:?}");
}

// what this catches: text with an interior NUL truncating what is parsed (it crosses by length).
#[test]
fn text_crosses_by_length_not_terminator() {
    let render = ChatRender::content_only();
    let parsed = render.and_then(|render| render.parse("a\0b", &[], false));
    assert!(matches!(&parsed, Ok(json) if json.contains(r#""content":"a\u0000b""#)), "{parsed:?}");
}


// what this catches: her call read from her text alone. A template's parser matches its markers (`<tool_call>`,
// `<think>`) by token id since upstream's token-aware parsing (1014775c8), so a parse of text with no ids returned
// every call as content, and the text lift kept each object argument as a string (the M5, 2026-12-05: every
// code/edit refused, `edit_mode` a JSON string). Her ids read the call, its object argument an object; her text
// without them is refused, never parsed as all content.
#[test]
fn her_call_is_read_from_her_ids() {
    let vendor = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../vendor/llama.cpp/models");
    let Ok(model) = crate::Model::load_vocab(vendor.join("ggml-vocab-qwen35.gguf")) else { panic!("the vendored Qwen vocab") };
    let Ok(template) = std::fs::read_to_string(vendor.join("templates/Qwen4-35B-A3B.jinja")) else { panic!("the vendored Qwen template") };
    let Ok(templates) = ChatTemplates::new(&model, Some(&template)) else { panic!("templates refused") };
    let request = r##"{"messages":[{"role":"user","content":"append x to a.rs"}],"add_generation_prompt":true,"enable_thinking":true,
        "tools":[{"type":"function","function":{"name":"code_edit","description":"Edit a file.","parameters":{"type":"object",
        "properties":{"edit_mode":{"$ref":"#/definitions/EditMode"},"file_path":{"type":"string"}},"required":["edit_mode","file_path"],
        "definitions":{"EditMode":{"oneOf":[{"type":"object","properties":{"type":{"enum":["append"],"type":"string"},
        "content":{"type":"string"}},"required":["type","content"]}]}}}}}]}"##;
    let Ok(render) = templates.render(request, ReasoningFormat::Auto) else { panic!("render refused") };
    let written = "I append it.\n</think>\n\n<tool_call>\n<function=code_edit>\n<parameter=edit_mode>\n{\"type\": \"append\", \"content\": \"x\"}\n</parameter>\n<parameter=file_path>\na.rs\n</parameter>\n</function>\n</tool_call>";
    let Ok(ids) = model.tokenize(written, false, true) else { panic!("tokenize refused") };
    let parsed = render.parse(written, &ids, false);
    assert!(matches!(&parsed, Ok(json) if json.contains(r#"\"edit_mode\":{\"type\": \"append\""#) && json.contains(r#""reasoning_content":"I append it.""#)), "{parsed:?}");
    assert!(render.parse(written, &[], false).is_err(), "her text without her ids is refused");
}
