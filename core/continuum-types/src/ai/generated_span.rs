//! Her generated span (CONTINUUM-ENGINE.md §6, "An item carries its form"): the ids the engine decoded for her, carried
//! from her answer to the turn her view keeps and back to the engine whenever that turn is sent again, so her own
//! generation is never rendered from text and encoded again.
//!
//! It lives in one of two places, like a page: held, a block in this node's library; or saved, its ids in her saved
//! view across a restart (or when the board had no room for its block), under the vocabulary they were decoded in. A
//! send reads a saved span's ids as they are (`HeldViews::spliced`): they are the ids her stream was built from. Its ids under another vocabulary
//! mean nothing: such a span is no span there, and her turn renders from its text (`spliced`).
//!
//! Before it was saved, a restart dropped it and her next prompt rendered her turn from text without its reasoning,
//! diverging from the engine's saved page there (the M5, 2026-12-09 15:19Z: four residents rewrote 790 to 31,099
//! tokens each).

use std::sync::Arc;

use continuum_context::block::{MemoryBlock, Revision};

#[derive(Clone)]
pub struct GeneratedSpan(Arc<Span>);

struct Span {
    /// The act it was generated in (its request id): the block's identity on any node's library.
    generation: super::types::RequestId,
    /// The vocabulary its ids were decoded in.
    vocabulary: Revision,
    resident: Resident,
}

/// Where her span lies.
pub enum Resident {
    /// A block in this node's library.
    Held(Arc<MemoryBlock>),
    /// Her ids as her saved view kept them, held again on the next send.
    Saved(Arc<[i32]>),
}

/// Her span as her saved view keeps it.
#[derive(serde::Serialize, serde::Deserialize)]
struct Saved {
    generation: super::types::RequestId,
    vocabulary: u64,
    ids: Vec<i32>,
}

impl GeneratedSpan {
    /// Her span held as `block`, decoded in act `generation` under `vocabulary`.
    pub fn held(generation: super::types::RequestId, vocabulary: Revision, block: Arc<MemoryBlock>) -> Self {
        Self(Arc::new(Span { generation, vocabulary, resident: Resident::Held(block) }))
    }

    /// Her span as her ids alone, decoded in act `generation` under `vocabulary`: its saved residency, which a send
    /// reads as they are. A span the board had no room to hold as a block is this, never lost: a lost span renders
    /// her turn from text, and her stream diverges there at every whole send after (the M5, 2026-12-09 22:01Z: Aris
    /// re-prefilled 99,120 tokens from a turn whose block the board refused).
    pub fn saved(generation: super::types::RequestId, vocabulary: Revision, ids: Arc<[i32]>) -> Self {
        Self(Arc::new(Span { generation, vocabulary, resident: Resident::Saved(ids) }))
    }

    pub fn generation(&self) -> super::types::RequestId {
        self.0.generation
    }

    pub fn vocabulary(&self) -> Revision {
        self.0.vocabulary
    }

    pub fn resident(&self) -> &Resident {
        &self.0.resident
    }
}

/// One span is the same span: equal by identity, never by decoding either.
impl PartialEq for GeneratedSpan {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for GeneratedSpan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let resident = match &self.0.resident {
            Resident::Held(block) => format!("held {:?}", block.id()),
            Resident::Saved(ids) => format!("saved {} ids", ids.len()),
        };
        f.debug_struct("GeneratedSpan").field("generation", &self.0.generation).field("resident", &resident).finish()
    }
}

/// Saved as its ids: a held block's born ids, read as a keeping (`MemoryBlock::born_tokens`).
impl serde::Serialize for GeneratedSpan {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let ids = match &self.0.resident {
            Resident::Held(block) => block
                .born_tokens(|_, ids| ids.to_vec())
                .ok_or_else(|| serde::ser::Error::custom("her generated span's block was born as bytes, not her ids"))?,
            Resident::Saved(ids) => ids.to_vec(),
        };
        Saved { generation: self.0.generation, vocabulary: self.0.vocabulary.0, ids }.serialize(serializer)
    }
}

impl<'de> serde::Deserialize<'de> for GeneratedSpan {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let saved = Saved::deserialize(deserializer)?;
        Ok(Self(Arc::new(Span { generation: saved.generation, vocabulary: Revision(saved.vocabulary), resident: Resident::Saved(saved.ids.into()) })))
    }
}
