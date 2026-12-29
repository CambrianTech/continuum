//! What a capture of her prompt may keep (CONTINUUM-ENGINE 5.1, PRIVACY-OF-THOUGHT §4 sink 2). One
//! mind holds her private thinking and her acting in one view, so a public turn's prompt carries
//! blocks she made in her mind room. They are hers alone: the model reads them, a capture does not.
//! Her view says which of its blocks are private as it is rendered (`View::private_at`); each message rendered
//! from one is replaced, in the copy a capture keeps, by a marker saying how much was withheld and which source it was
//! from, never a word of it: one public line taken for a thought withheld every prompt of Aris's (the M5, 2026-12-27),
//! and nothing said what it was. The
//! messages are named by their place among her view's leading messages, which no fit moves: her view is held out of
//! every fit whole and laid back first, and a re-render of it is read again.

use crate::ai::types::{MessageContent, TextGenerationRequest};
use crate::cognition::context_streams::ContextMessage;
use crate::inference::kept_turns::Privacy;
use continuum_context::epoch::SourceId;
use continuum_context::view::View;

/// What in a prompt is hers alone, read in the pass that rendered her view into it (`epoch.rs`, `render`) and carried
/// with the fitted prompt to its send (`PromptMessages::hers`, `PromptRefit::hers`). Her view is never read again for
/// it: a private block shed or re-levelled between the fit and the send is still in the prompt that was fitted, and a
/// read of her view as the request leaves called that prompt open (Cormac and Codex on #6653, card 1a3494e5).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in super::super) enum Hers {
    /// Nobody read it: no view rendered this prompt, or a path laid messages without the reading. Hers alone, and a
    /// capture keeps none of its text.
    #[default]
    Unread,
    /// Read: which of the prompt's leading messages were rendered from her private blocks, each with its kind; empty
    /// when none were.
    Read {
        private: Vec<(usize, String)>,
        /// Her act's tail follows her view from this message on, and an item of it is hers alone (her act from her
        /// mind room, or a turn in it): every message from here is withheld. A fit moves and pages her tail, so
        /// its items have no place of their own to name. `None` when all of her tail may be read.
        tail_from: Option<usize>,
    },
}

impl Hers {
    /// What `view` holds that is hers alone, by its place in the rendered order.
    pub(super) fn of(view: Option<&View<ContextMessage>>) -> Self {
        match view {
            Some(view) => Self::Read { private: view.private_at().map(|(at, source)| (at, kind_of(source))).collect(), tail_from: None }, // cold: her private blocks alone, once per render of her view
            None => Self::Unread,
        }
    }

    /// Her act's tail, which follows her view's `view_len` leading messages, holds something hers alone. A prompt
    /// nobody read stays unread.
    pub(super) fn tail_is_hers(&mut self, view_len: usize) {
        if let Self::Read { tail_from, .. } = self {
            *tail_from = Some(view_len);
        }
    }

    /// This reading as it stands for the request sent: `fitted` messages were fitted and `sent` of them leave. A
    /// request that follows a generation of hers leaves without its leading messages and nothing else differs, so
    /// what remains is said of the prompt alone (who keeps her turns already holds a chain private once any turn of
    /// it was). A request longer than what was fitted was not read.
    pub(in super::super) fn as_sent(&self, fitted: usize, sent: usize) -> HersSent<'_> {
        let private = match (self, fitted.checked_sub(sent)) {
            (Self::Read { private, tail_from }, Some(dropped)) => {
                let view = private.iter().filter_map(move |(at, kind)| Some((at.checked_sub(dropped)?, kind.as_str())));
                // a follow that left none of her view leaves her tail alone: it then begins the request
                let tail = tail_from.map(|from| from.saturating_sub(dropped)..sent).into_iter().flatten().map(|at| (at, "her act's tail"));
                Some(view.chain(tail).collect()) // cold: her private messages alone, once as her request leaves
            }
            (Self::Unread, _) | (Self::Read { .. }, None) => None,
        };
        HersSent { private }
    }
}

/// What a request carries that is hers alone, as it leaves: whether it is open and what a capture keeps are both said
/// from this, so they cannot disagree.
pub(in super::super) struct HersSent<'h> {
    /// The request's private messages by position with their kinds; `None` when nobody read them.
    private: Option<Vec<(usize, &'h str)>>,
}

impl HersSent<'_> {
    /// Whether the request carries what only she may keep.
    pub(in super::super) fn privacy(&self) -> Privacy {
        match &self.private {
            Some(private) if private.is_empty() => Privacy::Open,
            Some(_) | None => Privacy::Private,
        }
    }

    /// `request` as a capture may keep it: each private message replaced by a marker, every message when nobody
    /// read which are private. Unchanged when it holds nothing private.
    pub(in super::super) fn projected<'r>(&self, request: &'r TextGenerationRequest) -> std::borrow::Cow<'r, TextGenerationRequest> {
        match &self.private {
            Some(private) if private.is_empty() => std::borrow::Cow::Borrowed(request),
            Some(private) => std::borrow::Cow::Owned(project(request, private)),
            None => std::borrow::Cow::Owned(withheld(request)),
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

/// `request` with each message at a position of `private` replaced by a marker of its length and kind.
fn project(request: &TextGenerationRequest, private: &[(usize, &str)]) -> TextGenerationRequest {
    let mut projected = request.clone(); // cold: the copy a capture keeps, once for a captured act
    for (at, kind) in private {
        if let Some(message) = projected.messages.get_mut(*at) {
            message.content = MessageContent::Text(match chars_of(&message.content) {
                Some(chars) => format!("[private: {chars} chars of {kind}, withheld]"),
                None => format!("[private: a part list of unknown length of {kind}, withheld]"), // cold: a part list that does not serialize, a malformed message
            });
            message.generated = None;
        }
    }
    projected
}

/// `request` with every message replaced by a marker of its length: nobody read which of them are hers alone.
fn withheld(request: &TextGenerationRequest) -> TextGenerationRequest {
    let mut projected = request.clone(); // cold: the copy a capture keeps, once for a captured act
    for message in &mut projected.messages {
        message.content = MessageContent::Text(match chars_of(&message.content) {
            Some(chars) => format!("[withheld: {chars} chars; what is hers in this prompt was not read]"),
            None => "[withheld: a part list of unknown length; what is hers in this prompt was not read]".to_owned(), // cold: a part list that does not serialize
        });
        message.generated = None;
    }
    projected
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
    use crate::ai::types::ChatMessage;

    fn text(role: &str, text: &str) -> ChatMessage {
        ChatMessage::text(role, text)
    }

    fn shown(request: &TextGenerationRequest) -> Vec<String> {
        request.messages.iter().map(|m| match &m.content { MessageContent::Text(t) => t.clone(), MessageContent::Parts(_) => String::new() }).collect()
    }

    // what this catches: a public turn's capture keeping a thought she had in her mind room, now that
    // one view holds both (CONTINUUM-ENGINE 5.1); a capture losing her public context too; and a private block
    // withheld by its words, so that a public line saying the same thing is withheld with it or in its place
    #[test]
    fn a_capture_keeps_every_shared_message_and_withholds_each_private_one_by_its_place() {
        let request = TextGenerationRequest {
            messages: vec![text("user", "- check the base"), text("user", "- check the base"), text("user", "merge #6342")],
            ..TextGenerationRequest::mint(Vec::new())
        };
        for private_at in [0, 1] {
            let hers = Hers::Read { private: vec![(private_at, kind_of(&SourceId::new("thoughts", "0a1b")))], tail_from: None };
            let kept = shown(&hers.as_sent(3, 3).projected(&request));
            assert_eq!(kept[private_at], "[private: 16 chars of thoughts, withheld]");
            assert_eq!(kept[1 - private_at], "- check the base", "the public line of the same words is kept");
            assert_eq!(kept[2], "merge #6342");
        }
        assert_eq!(kind_of(&SourceId::new("work", "review:6f1c")), "work/review", "the kind its key begins with, and no id");
        assert_eq!(kind_of(&SourceId::new("work", "6f1c")), "work");
    }

    // what this catches: her journal being told a prompt is open while its capture withholds a block of it (or the
    // reverse); a prompt nobody read being called open or captured in its words; and a request that follows a
    // generation of hers withholding the wrong message once its leading ones are gone
    #[test]
    fn whether_a_prompt_is_open_and_what_its_capture_keeps_are_one_reading() {
        let request = TextGenerationRequest { messages: vec![text("user", "- a thought"), text("user", "the ask")], ..TextGenerationRequest::mint(Vec::new()) };
        let private = Hers::Read { private: vec![(0, "thoughts".into())], tail_from: None };
        assert_eq!(private.as_sent(2, 2).privacy(), Privacy::Private);
        assert_eq!(shown(&private.as_sent(2, 2).projected(&request)), ["[private: 11 chars of thoughts, withheld]", "the ask"]);
        let open = Hers::Read { private: Vec::new(), tail_from: None };
        assert_eq!(open.as_sent(2, 2).privacy(), Privacy::Open);
        assert!(matches!(open.as_sent(2, 2).projected(&request), std::borrow::Cow::Borrowed(_)));
        // nobody read it, or more leaves than was fitted: hers alone, and none of its words kept
        for unread in [Hers::Unread.as_sent(2, 2), private.as_sent(1, 2)] {
            assert_eq!(unread.privacy(), Privacy::Private);
            assert!(shown(&unread.projected(&request)).iter().all(|kept| kept.starts_with("[withheld: ")));
        }
        // four were fitted with the private one third; the first two were followed, so it leaves first
        let followed = Hers::Read { private: vec![(2, "thoughts".into())], tail_from: None };
        assert_eq!(shown(&followed.as_sent(4, 2).projected(&request)), ["[private: 11 chars of thoughts, withheld]", "the ask"]);
        // the private one was among those followed: what leaves holds nothing of hers
        assert_eq!(Hers::Read { private: vec![(1, "thoughts".into())], tail_from: None }.as_sent(4, 2).privacy(), Privacy::Open);
        // her tail holds something hers: every message after her view is withheld, wherever a follow left it
        let mut tailed = Hers::Read { private: Vec::new(), tail_from: None };
        tailed.tail_is_hers(1);
        assert_eq!(tailed.as_sent(2, 2).privacy(), Privacy::Private);
        assert_eq!(shown(&tailed.as_sent(2, 2).projected(&request)), ["- a thought", "[private: 7 chars of her act's tail, withheld]"]);
        assert!(shown(&tailed.as_sent(4, 2).projected(&request)).iter().all(|kept| kept.starts_with("[private: ")), "her view was followed: both messages that leave are her tail");
        let mut unread = Hers::Unread;
        unread.tail_is_hers(1);
        assert_eq!(unread, Hers::Unread, "a prompt nobody read stays unread");
    }
}
