//! A memory block (CONTINUUM-ENGINE.md §6, "The block owns its forms" and "Born in one form, the rest on request"):
//! one occurrence's content as an object that owns every form of it. It is born in the form it arrived in (a tool
//! result or a message as bytes, her generated span as token ids) and makes each other form from that one the first
//! time something reads it, keeping it while its tier keeps it. Text is a form for readers only: the engine reads
//! `tokens()`, recall reads `embedding()`, and neither passes through a string. Making a form ahead of need is the
//! same accessor called earlier, or the block told when it will be read ([`MemoryBlock::expect`]). Holders share a
//! block by `Arc`; nothing outside it keeps a table about it.

use std::sync::Arc;

mod encoders;
mod form;
mod reads;

pub use encoders::{Embed, EmbedRefused, Encode, Revision};
pub use form::Made;
pub use reads::{FormKind, Reads, Usage};

use crate::cause::{ContentHash, ElementId};
use form::Form;

/// The form a block was born in: its source of truth, never released.
#[derive(Clone, Debug, PartialEq)]
pub enum Born {
    Bytes(Arc<[u8]>),
    Tokens(Made<Arc<[i32]>>),
}

/// A token-born block read under a tokenizer it was not born under: its ids mean nothing there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stale {
    pub born: Revision,
    pub now: Revision,
}

/// Why a block's embedding was not made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EmbeddingRefused {
    Stale(Stale),
    Embedder(EmbedRefused),
}

/// The encoders a block makes its forms with: the node's tokenizer and embedder, shared by every block.
#[derive(Clone)]
pub struct Encoders {
    pub encode: Arc<dyn Encode>,
    pub embed: Arc<dyn Embed>,
}

pub struct MemoryBlock {
    id: ElementId,
    content: ContentHash,
    born: Born,
    bytes: Form<Arc<[u8]>>,
    tokens: Form<Arc<[i32]>>,
    embedding: Form<Arc<[f32]>>,
    reads: Reads,
    encoders: Encoders,
}

impl MemoryBlock {
    /// A block born as bytes: a tool result, a message, a file revision.
    pub fn from_bytes(id: ElementId, bytes: Arc<[u8]>, encoders: Encoders) -> Self {
        Self::born(id, ContentHash::of_bytes(&bytes), Born::Bytes(bytes), encoders)
    }

    /// A block born as token ids under the encoder's current revision: her generated span.
    pub fn from_tokens(id: ElementId, ids: Arc<[i32]>, encoders: Encoders) -> Self {
        let revision = encoders.encode.revision();
        Self::born(id, ContentHash::of_tokens(revision.0, &ids), Born::Tokens(Made { revision, value: ids }), encoders)
    }

    fn born(id: ElementId, content: ContentHash, born: Born, encoders: Encoders) -> Self {
        Self { id, content, born, bytes: Form::empty(), tokens: Form::empty(), embedding: Form::empty(), reads: Reads::new(), encoders }
    }

    pub fn id(&self) -> ElementId {
        self.id
    }

    pub fn content(&self) -> ContentHash {
        self.content
    }

    pub fn born_as(&self) -> FormKind {
        match self.born {
            Born::Bytes(_) => FormKind::Bytes,
            Born::Tokens(_) => FormKind::Tokens,
        }
    }

    /// Its token ids under the current tokenizer, read in `frame`: born ones as they are, else encoded once.
    pub fn tokens(&self, frame: u64) -> Result<Made<Arc<[i32]>>, Stale> {
        self.reads.read(FormKind::Tokens, frame);
        let now = self.encoders.encode.revision();
        match &self.born {
            Born::Tokens(made) if made.revision == now => Ok(made.clone()),
            Born::Tokens(made) => Err(Stale { born: made.revision, now }),
            Born::Bytes(bytes) => Ok(self.tokens.get_or_make(now, || self.encoders.encode.encode(bytes))),
        }
    }

    /// Its bytes, read in `frame` by something that needs them (a person, a text tool, the embedder): born ones as
    /// they are, else decoded once.
    pub fn bytes(&self, frame: u64) -> Result<Arc<[u8]>, Stale> {
        self.reads.read(FormKind::Bytes, frame);
        self.whole()
    }

    /// The bytes without counting a read: what the block's own forms are made from.
    fn whole(&self) -> Result<Arc<[u8]>, Stale> {
        match &self.born {
            Born::Bytes(bytes) => Ok(Arc::clone(bytes)),
            Born::Tokens(made) => {
                let now = self.encoders.encode.revision();
                if made.revision != now {
                    return Err(Stale { born: made.revision, now });
                }
                Ok(self.bytes.get_or_make(now, || self.encoders.encode.decode(&made.value)).value)
            }
        }
    }

    /// Its embedding under the current embedder, read in `frame`: made once from its bytes.
    pub fn embedding(&self, frame: u64) -> Result<Made<Arc<[f32]>>, EmbeddingRefused> {
        self.reads.read(FormKind::Embedding, frame);
        self.embedding.try_get_or_make(self.encoders.embed.revision(), || {
            let whole = self.whole().map_err(EmbeddingRefused::Stale)?;
            self.encoders.embed.embed(&whole).map_err(EmbeddingRefused::Embedder)
        })
    }

    /// Something expects to read `form` in `frame`; the cache reads it from [`Self::usage`].
    pub fn expect(&self, form: FormKind, frame: u64) {
        self.reads.expect(form, frame);
    }

    pub fn usage(&self, form: FormKind) -> Usage {
        self.reads.usage(form)
    }

    /// Whether `form` is held now under its encoder's current revision, without making it.
    pub fn holds(&self, form: FormKind) -> bool {
        match (form, &self.born) {
            (FormKind::Bytes, Born::Bytes(_)) => true,
            (FormKind::Tokens, Born::Tokens(made)) => made.revision == self.encoders.encode.revision(),
            (FormKind::Bytes, Born::Tokens(_)) => self.bytes.holds(self.encoders.encode.revision()),
            (FormKind::Tokens, Born::Bytes(_)) => self.tokens.holds(self.encoders.encode.revision()),
            (FormKind::Embedding, _) => self.embedding.holds(self.encoders.embed.revision()),
        }
    }

    /// Its tier lets `form` go; the form it was born in is never let go.
    pub fn release(&self, form: FormKind) {
        match form {
            FormKind::Bytes => self.bytes.release(),
            FormKind::Tokens => self.tokens.release(),
            FormKind::Embedding => self.embedding.release(),
        }
    }
}

#[cfg(test)]
mod tests;
