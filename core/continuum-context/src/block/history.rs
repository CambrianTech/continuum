//! What a block is and where it came from; its history of states and costs is its life (`continuum_blocks::life`) (Joel, 2026-12-02:
//! "easy to learn from if the encapsulated object maintains what it is and from where. This makes it far easier to
//! find patterns. Can even keep a small history of its states. You'd find the expensive objects and optimize them").
//! The cache and any learner read it from the block itself: which kinds, from which producers, cost the most making
//! and moving.

use super::reads::FormKind;
use crate::cause::ElementId;

/// What a block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A person's or a peer's message.
    Message,
    /// What a tool returned.
    ToolResult,
    /// A file at one revision.
    FileRevision,
    /// A span she generated (her thinking, her answer, her calls).
    Generated,
    /// A perception: an image, a sound, a scene.
    Perception,
    /// A head many sequences open with: identity, tool schemas, a template's control tokens.
    SharedHead,
}

/// What it is and where it came from: the producer occurrence it followed from (a tool call, her turn, a sense).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Origin {
    pub kind: Kind,
    pub from: ElementId,
}

/// One state a context block passed through.
pub type Entry = continuum_blocks::life::Entry<FormKind>;
pub use continuum_blocks::life::Cost;
pub(crate) type History = continuum_blocks::life::History<FormKind>;
