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
