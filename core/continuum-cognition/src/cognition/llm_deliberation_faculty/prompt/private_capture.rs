//! What a capture of her prompt may keep (CONTINUUM-ENGINE 5.1, PRIVACY-OF-THOUGHT §4 sink 2). One
//! mind holds her private thinking and her acting in one view, so a public turn's prompt carries
//! blocks she made in her mind room. They are hers alone: the model reads them, a capture does not.
//! Her view says which of its blocks are private (`View::render_visible`); each message rendered
//! from one is replaced, in the copy a capture keeps, by a marker saying how much was withheld. The
//! messages are named by what they are, so a refit that dropped or moved messages changes nothing.

use crate::ai::types::{ChatMessage, MessageContent, TextGenerationRequest};
use continuum_context::perceived::Visibility;

use super::super::LlmDeliberationFaculty;

impl LlmDeliberationFaculty {
    /// `request` as a capture may keep it: every message her view rendered from a private block
    /// replaced by a marker. Unchanged when her view holds nothing private.
    pub(in super::super) fn projected_for_capture(&self, activity: continuum_persona_engine::protocol::ActivityId, request: &TextGenerationRequest) -> TextGenerationRequest {
        let private: Vec<ChatMessage> = self.views.with(activity, |view| match view {
            Some(view) => view
                .render_visible()
                .filter(|(_, visibility)| *visibility == Visibility::Private)
                .map(|(message, _)| message.to_chat())
                .collect(),
            None => Vec::new(),
        });
        project(request, &private)
    }
}

/// `request` with each message equal to one of `private` replaced by a marker of its length.
fn project(request: &TextGenerationRequest, private: &[ChatMessage]) -> TextGenerationRequest {
    let mut projected = request.clone();
    if private.is_empty() {
        return projected;
    }
    for message in &mut projected.messages {
        if private.iter().any(|hers| same(hers, message)) {
            let chars = chars_of(&message.content);
            message.content = MessageContent::Text(format!("[private: {chars} chars from her mind room, withheld]"));
        }
    }
    projected
}

fn same(a: &ChatMessage, b: &ChatMessage) -> bool {
    a.role == b.role
        && match (&a.content, &b.content) {
            (MessageContent::Text(a), MessageContent::Text(b)) => a == b,
            (MessageContent::Parts(a), MessageContent::Parts(b)) => {
                serde_json::to_value(a).ok().is_some_and(|a| serde_json::to_value(b).ok().is_some_and(|b| a == b))
            }
            _ => false,
        }
}

fn chars_of(content: &MessageContent) -> usize {
    match content {
        MessageContent::Text(text) => text.chars().count(),
        MessageContent::Parts(parts) => serde_json::to_string(parts).map_or(0, |json| json.chars().count()), // map_or: a part list that does not serialize reports no length, and is still withheld
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(role: &str, text: &str) -> ChatMessage {
        ChatMessage::text(role, text.to_owned())
    }

    // what this catches: a public turn's capture keeping a thought she had in her mind room, now that
    // one view holds both (CONTINUUM-ENGINE 5.1); or a capture losing her public context too.
    #[test]
    fn a_capture_keeps_every_shared_message_and_withholds_each_private_one() {
        let request = TextGenerationRequest {
            messages: vec![text("user", "- read the card"), text("user", "- worried the review missed the base"), text("user", "merge #6342")],
            ..Default::default()
        };
        let projected = project(&request, &[text("user", "- worried the review missed the base")]);
        let shown: Vec<String> = projected.messages.iter().map(|m| match &m.content { MessageContent::Text(t) => t.clone(), MessageContent::Parts(_) => String::new() }).collect();
        assert_eq!(shown[0], "- read the card");
        assert_eq!(shown[1], "[private: 36 chars from her mind room, withheld]");
        assert_eq!(shown[2], "merge #6342");
        assert_eq!(project(&request, &[]).messages.len(), 3, "nothing private, nothing changes");
    }
}
