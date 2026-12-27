//! What a capture of her prompt may keep (CONTINUUM-ENGINE 5.1, PRIVACY-OF-THOUGHT §4 sink 2). One
//! mind holds her private thinking and her acting in one view, so a public turn's prompt carries
//! blocks she made in her mind room. They are hers alone: the model reads them, a capture does not.
//! Her view says which of its blocks are private (`View::private_blocks`); each message rendered
//! from one is replaced, in the copy a capture keeps, by a marker saying how much was withheld and which source it was
//! from, never a word of it: one public line taken for a thought withheld every prompt of Aris's (the M5, 2026-12-27),
//! and nothing said what it was. The
//! messages are named by what they are, so a refit that dropped or moved messages changes nothing.

use crate::ai::types::{ChatMessage, MessageContent, TextGenerationRequest};
use continuum_context::epoch::SourceId;

use super::super::LlmDeliberationFaculty;

impl LlmDeliberationFaculty {
    /// Whether her view of `activity` holds a block that is hers alone, so a prompt rendered from it carries one. A
    /// prompt no view rendered carries no block of hers, as its capture has always read it.
    pub(in super::super) fn hers_alone(&self, activity: continuum_persona_engine::protocol::ActivityId) -> crate::inference::kept_turns::Privacy {
        use crate::inference::kept_turns::Privacy;
        self.views.with(activity, |view| match view {
            Some(view) if view.private_blocks().next().is_some() => Privacy::Private,
            Some(_) | None => Privacy::Open,
        })
    }

    /// `request` as a capture may keep it: every message her view rendered from a private block
    /// replaced by a marker. Unchanged when her view holds nothing private.
    pub(in super::super) fn projected_for_capture<'r>(&self, activity: continuum_persona_engine::protocol::ActivityId, request: &'r TextGenerationRequest) -> std::borrow::Cow<'r, TextGenerationRequest> {
        let private: Vec<(ChatMessage, String)> = self.views.with(activity, |view| match view {
            Some(view) => view
                .private_blocks()
                .map(|(message, source)| (message.to_chat(), kind_of(source)))
                .collect(),
            None => Vec::new(),
        });
        match private.is_empty() {
            true => std::borrow::Cow::Borrowed(request),
            false => std::borrow::Cow::Owned(project(request, &private)),
        }
    }
}

/// The kind of block `source` names: its source, and the word its key begins with when it has one (`work/review`). The rest
/// of a key is an id, and is not said.
fn kind_of(source: &SourceId) -> String {
    match source.key().split_once(':') {
        Some((kind, _)) if kind.bytes().all(|byte| byte.is_ascii_alphabetic()) => format!("{}/{kind}", source.source()),
        _ => source.source().to_owned(), // cold: a private block of a captured request, a few bytes
    }
}

/// `request` with each message equal to one of `private` replaced by a marker of its length and kind.
fn project(request: &TextGenerationRequest, private: &[(ChatMessage, String)]) -> TextGenerationRequest {
    let mut projected = request.clone();
    for message in &mut projected.messages {
        if let Some((_, kind)) = private.iter().find(|(hers, _)| same(hers, message)) {
            message.content = MessageContent::Text(match chars_of(&message.content) {
                Some(chars) => format!("[private: {chars} chars of {kind}, withheld]"),
                None => format!("[private: a part list of unknown length of {kind}, withheld]"), // cold: a part list that does not serialize, a malformed message
            });
        }
    }
    projected
}

fn same(a: &ChatMessage, b: &ChatMessage) -> bool {
    a.role == b.role && same_content(&a.content, &b.content)
}

fn same_content(a: &MessageContent, b: &MessageContent) -> bool {
    match a {
        MessageContent::Text(a) => matches!(b, MessageContent::Text(b) if a == b),
        MessageContent::Parts(a) => matches!(b, MessageContent::Parts(b) if a == b),
    }
}

/// The length of what is withheld; `None` when a part list does not serialize (it is still withheld).
fn chars_of(content: &MessageContent) -> Option<usize> {
    match content {
        MessageContent::Text(text) => Some(text.chars().count()),
        MessageContent::Parts(parts) => serde_json::to_string(parts).ok().map(|json| json.chars().count()), // boundary: a capture's length marker counts the wire text of her parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(role: &str, text: &str) -> ChatMessage {
        ChatMessage::text(role, text)
    }

    // what this catches: a public turn's capture keeping a thought she had in her mind room, now that
    // one view holds both (CONTINUUM-ENGINE 5.1); or a capture losing her public context too.
    #[test]
    fn a_capture_keeps_every_shared_message_and_withholds_each_private_one() {
        let request = TextGenerationRequest {
            messages: vec![text("user", "- read the card"), text("user", "- worried the review missed the base"), text("user", "merge #6342")],
            ..TextGenerationRequest::mint(Vec::new())
        };
        let projected = project(&request, &[(text("user", "- worried the review missed the base"), kind_of(&SourceId::new("thoughts", "0a1b")))]);
        let shown: Vec<String> = projected.messages.iter().map(|m| match &m.content { MessageContent::Text(t) => t.clone(), MessageContent::Parts(_) => String::new() }).collect();
        assert_eq!(shown[0], "- read the card");
        assert_eq!(shown[1], "[private: 36 chars of thoughts, withheld]");
        assert_eq!(shown[2], "merge #6342");
        assert_eq!(project(&request, &[]).messages.len(), 3, "nothing private, nothing changes");
        assert_eq!(kind_of(&SourceId::new("work", "review:6f1c")), "work/review", "the kind its key begins with, and no id");
        assert_eq!(kind_of(&SourceId::new("work", "6f1c")), "work");
    }
}
