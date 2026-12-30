//! Her context as streams of keyed items ([`continuum_context`]): her conversation, her
//! actions, her thoughts and each standing grounding block. Every act her view appends only
//! the items that changed, so the engine reuses the whole previous prompt; turnover, the
//! only rewrite, collapses older items to their pointers once, at an epoch start
//! (docs/architecture/CONTINUUM-ENGINE.md, "sources are streams").
//!
//! One adapter per source, each small: a new source is a new file here, never a branch in
//! the prompt assembly.

pub(crate) mod actions;
pub(crate) mod activity;
pub(crate) mod blocks;
pub(crate) mod conversation;
pub(crate) mod facts;
pub(crate) mod held_work;
pub(crate) mod native;
pub(crate) mod notices;
pub(crate) mod open_views;
pub(crate) mod recall;
pub(crate) mod tail;
pub(crate) mod tasks;
pub(crate) mod thoughts;

use continuum_context::epoch::Block;

use crate::ai::generated_span::GeneratedSpan;
use crate::ai::types::ChatMessage;
use crate::cognition::working_memory::WorkingMemory;

/// The streams her working memory feeds her view: her actions, her thoughts, her open views
/// and the notices her substrate posted. Built once per use from her memory, never assembled
/// by hand.
/// Which producer named an occurrence: part of its id, so an act and a turn never share one.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Producer {
    Act,
    Turn,
    OpenView,
    Thought,
    Notice,
    Standing,
    Task,
    /// Her held work (`held_work`): a card in a state, an ended claim, a rejected claim.
    Work,
    /// A perception fact about her situation (`facts`).
    Fact,
    /// A line of her act's tail named by what it says (`tail`): her framing, her working context,
    /// her statement, an empty room's world state, her call. Last, so no earlier id moves.
    Tail,
    Recall,
}

/// An occurrence's id from its producer's own stable identity: whose (`persona`), which producer,
/// and the producer's id for it (an act's `seq`, a turn's event, a view's key). Deterministic, so it
/// survives epochs and restarts exactly as long as the producer's identity does.
pub(crate) fn element(persona: uuid::Uuid, producer: Producer, local: &[u8]) -> continuum_context::cause::ElementId {
    continuum_context::cause::ElementId::of(&[persona.as_bytes(), &[producer as u8], local])
}

/// A standing item of `source` (a banner, a block that leads her view): the root of its activity,
/// resident whole. Its id is namespaced by the source, so two sources' banners never share one.
pub(crate) fn standing(persona: uuid::Uuid, source: &str, key: &str, message: ContextMessage) -> continuum_context::source::Item<ContextMessage> {
    use continuum_context::cause::{Cause, Origin};
    let id = element(persona, Producer::Standing, format!("{source}/{key}").as_bytes());
    continuum_context::source::Item::whole(id, Cause::Root(Origin::ActivityStart), key, message.clone()).with_pointer(message)
}

pub(crate) struct MemoryStreams<'a> {
    pub actions: actions::Actions<'a>,
    pub thoughts: thoughts::Thoughts<'a>,
    pub tasks: tasks::Tasks<'a>,
    pub open_views: open_views::OpenViews<'a>,
    pub notices: notices::Notices<'a>,
}

/// Who may read what she made in `room`: her alone when it is her mind room (CONTINUUM-ENGINE 5.1,
/// PRIVACY-OF-THOUGHT §4), everyone who reads her view otherwise. The one rule every source asks; an
/// element with no room (a system notice, a file she read) is shared.
pub(crate) fn visibility_in(persona: uuid::Uuid, room: Option<uuid::Uuid>) -> continuum_context::perceived::Visibility {
    match room {
        Some(room) if continuum_base::mind_room::is_private_room(persona, room) => continuum_context::perceived::Visibility::Private,
        _ => continuum_context::perceived::Visibility::Shared,
    }
}

impl<'a> MemoryStreams<'a> {
    pub fn of(memory: &'a WorkingMemory, persona: uuid::Uuid, activity: continuum_persona_engine::protocol::ActivityId) -> Self {
        Self {
            actions: actions::Actions { memory, persona, activity },
            thoughts: thoughts::Thoughts { memory, persona, activity },
            tasks: tasks::Tasks { memory, persona },
            open_views: open_views::OpenViews { memory, persona, activity },
            notices: notices::Notices { memory, persona },
        }
    }
}

/// Who a message of her view speaks as: her own voice, or anyone else's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Role {
    User,
    Assistant,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

/// One message of her context view: who it speaks as, and what it says. Serializable, so her
/// view is saved with her working memory and survives a restart.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct ContextMessage {
    pub role: Role,
    /// What it says: its text, or for a native message the text its parts carry (what it costs
    /// and is hashed by).
    pub text: String,
    /// Her native protocol (her calls, their results) when the message is one, as the request
    /// carried it (`native`): rendered back as the same protocol. Absent in a view saved before a
    /// prompt's tail joined it, which held text alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<Vec<native::NativePart>>,
    /// Her own generated span when this is a turn she wrote on this node's engine: sent again as her ids, never
    /// rendered from `text`. A form of the message, not its identity (equality and hash read role, text and native),
    /// saved with her view as its ids, so a restored turn is sent as her stream holds it (`GeneratedSpan`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated: Option<GeneratedSpan>,
}

/// A message is what it says: its span is a form of it, so a turn restored without one is the same turn.
impl PartialEq for ContextMessage {
    fn eq(&self, other: &Self) -> bool {
        (self.role, &self.text, &self.native) == (other.role, &other.text, &other.native)
    }
}

impl Eq for ContextMessage {}

impl std::hash::Hash for ContextMessage {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self.role, &self.text, &self.native).hash(state);
    }
}

impl ContextMessage {
    pub fn new(role: Role, text: String) -> Self {
        Self { role, text, native: None, generated: None }
    }

    pub fn user(text: String) -> Self {
        Self::new(Role::User, text)
    }

    pub fn to_chat(&self) -> ChatMessage {
        let content = match &self.native {
            None => crate::ai::types::MessageContent::Text(self.text.clone()),
            Some(parts) => Self::native_content(parts),
        };
        ChatMessage { role: self.role.as_str().to_owned(), content, name: None, generated: self.generated.clone() }
    }
}

impl Block for ContextMessage {
    fn text(&self) -> &str {
        &self.text
    }
}

/// Each source's weight in the window's one allocation (`flex_allocate`, the same scale as
/// its other claims: required input 10, the reply up to 8). The blocks she works from keep
/// the grounding claim's 6; her conversation, thoughts and results share history's 5.
pub(crate) mod priority {
    pub const GROUNDING: u8 = 6;
    pub const CONVERSATION: u8 = 5;
    pub const THOUGHTS: u8 = 5;
    pub const ACTIONS: u8 = 5;
    /// Required input, the allocation's top weight: a notice collapses to itself.
    pub const NOTICES: u8 = 10;
    /// What her situation shows now (a repetition, how many turns the room offered): grounding
    /// for this act, weighed like her conversation.
    pub const FACTS: u8 = 5;
    /// Her act's tail (`tail`): never a start source, so this weighs nothing in a start; its
    /// claims are the act's own (required input, her newest result, her last move).
    pub const TAIL: u8 = 10;
}

#[cfg(test)]
mod tests;
