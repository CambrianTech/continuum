//! A memory block (CONTINUUM-ENGINE.md §6, "The block owns its forms" and "Born in one form, the rest on request"):
//! one occurrence's content as an object that owns every form of it. It is born in the form it arrived in (a tool
//! result or a message as bytes, her generated span as token ids) and makes each other form from that one the first
//! time something reads it, keeping it while its tier keeps it. Text is a form for readers only: the engine reads
//! `tokens()`, recall reads `embedding()`, and neither passes through a string. Making a form ahead of need is the
//! same accessor called earlier, or the block told when it will be read ([`MemoryBlock::expect`]). Holders share a
//! block by `Arc`; nothing outside it keeps a table about it.

use std::num::NonZeroUsize;
use std::sync::{Arc, Weak};

mod encoders;
mod form;
mod history;
mod library;
mod reads;
mod tree;
mod watch;
mod worth;

pub use encoders::{Embed, EmbedRefused, Encode, Revision};
pub use form::Made;
pub use history::{Cost, Entry, Kind, Origin};
pub use library::{Found, Library};
pub use reads::{FormKind, Reads, Usage};
pub use watch::{Change, Watch};
pub use tree::Predicted;
pub use worth::{NextRead, Worth};

use crate::cause::{ContentHash, ElementId};
use form::{Form, Fresh};
use history::History;
use tree::Tree;

/// The form a block was born in: its source of truth, held for the block's life.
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

/// Everything a block is born with besides its content.
#[derive(Clone)]
pub struct Birth {
    pub id: ElementId,
    pub origin: Origin,
    pub encoders: Encoders,
    pub cache: Arc<dyn Watch>,
    /// The frame it was born in.
    pub frame: u64,
    /// How many of its recent states it keeps: the cache's choice for its kind (its lifetime cost sums every one).
    pub keep: NonZeroUsize,
}

pub struct MemoryBlock {
    /// Itself, as its cache holds it: every change it tells the cache hands the block, never a copy of its state.
    me: Weak<MemoryBlock>,
    cache: Arc<dyn Watch>,
    id: ElementId,
    origin: Origin,
    history: History,
    content: ContentHash,
    born: Born,
    bytes: Form<Arc<[u8]>>,
    tokens: Form<Arc<[i32]>>,
    embedding: Form<Arc<[f32]>>,
    reads: Reads,
    encoders: Encoders,
    tree: Tree,
}

impl MemoryBlock {
    /// A block born as bytes: a tool result, a message, a file revision.
    pub fn from_bytes(birth: Birth, bytes: Arc<[u8]>) -> Arc<Self> {
        Self::born(birth, ContentHash::of_bytes(&bytes), Born::Bytes(bytes))
    }

    /// A block born as token ids under the encoder's current revision: her generated span.
    pub fn from_tokens(birth: Birth, ids: Arc<[i32]>) -> Arc<Self> {
        let revision = birth.encoders.encode.revision();
        Self::born(birth, ContentHash::of_tokens(revision.0, &ids), Born::Tokens(Made { revision, value: ids }))
    }

    fn born(birth: Birth, content: ContentHash, born: Born) -> Arc<Self> {
        let Birth { id, origin, encoders, cache, frame, keep } = birth;
        let block = Arc::new_cyclic(|me| Self {
            me: Weak::clone(me),
            cache,
            id,
            origin,
            history: History::new(keep, frame),
            content,
            born,
            bytes: Form::empty(),
            tokens: Form::empty(),
            embedding: Form::empty(),
            reads: Reads::new(),
            encoders,
            tree: Tree::default(),
        });
        block.tell(Entry { frame, change: Change::Born, took: None, bytes: 0 });
        block
    }

    /// Record a state in its own history and tell its cache, with itself.
    fn tell(&self, entry: Entry) {
        self.history.record(entry);
        self.cache.changed(Weak::clone(&self.me), entry.change);
    }

    /// A read of `form` in `frame`, and the making it took if it made the form: both recorded and told.
    fn read(&self, form: FormKind, frame: u64, fresh: Fresh, bytes: usize) {
        self.reads.read(form, frame);
        self.spend_prediction(form, frame);
        if let Fresh::Made(took) = fresh {
            self.tell(Entry { frame, change: Change::Made(form), took: Some(took), bytes });
        }
        self.tell(Entry { frame, change: Change::Read(form), took: None, bytes: 0 });
        self.tell_parents(frame);
    }

    /// What it is and where it came from.
    pub fn origin(&self) -> Origin {
        self.origin
    }

    /// Its recent states, oldest first.
    pub fn history(&self) -> Vec<Entry> {
        self.history.entries()
    }

    /// What it has cost over its life.
    pub fn cost(&self) -> Cost {
        self.history.cost()
    }

    /// What keeping `form` fast is worth at frame `now`, from its own history: the time making it again would cost
    /// (as it measured), discounted by frames until its next read, per byte it holds. The cache orders by this.
    pub fn worth(&self, form: FormKind, now: u64) -> Worth {
        let made = self.history.form_cost(form);
        let usage = self.reads.usage(form);
        let (next, likely) = match (usage.expected, self.prediction(form), usage.last) {
            (Some(at), _, _) => (NextRead::Expected(at), 1.0),
            (None, Some(predicted), _) => (NextRead::Expected(predicted.frame), predicted.likely),
            (None, None, Some(last)) => (NextRead::Cadence { born: self.history.born(), last, reads: usage.reads }, 1.0),
            (None, None, None) => (NextRead::Unknown, 1.0),
        };
        match made.makes {
            0 => Worth(0.0), // never made here: nothing to save by keeping it (a born form is its source, not a copy)
            n => worth::of(made.making.div_f64(n as f64).mul_f64(likely), made.bytes / n as usize, next, now),
        }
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
        let now = self.encoders.encode.revision();
        let (made, fresh) = match &self.born {
            Born::Tokens(made) if made.revision == now => (made.clone(), Fresh::Held),
            Born::Tokens(made) => return Err(Stale { born: made.revision, now }),
            Born::Bytes(bytes) => self.tokens.get_or_make(now, || self.encoders.encode.encode(bytes)),
        };
        self.read(FormKind::Tokens, frame, fresh, made.value.len() * std::mem::size_of::<i32>());
        Ok(made)
    }

    /// Its bytes, read in `frame` by something that needs them (a person, a text tool, the embedder): born ones as
    /// they are, else decoded once.
    pub fn bytes(&self, frame: u64) -> Result<Arc<[u8]>, Stale> {
        let (whole, fresh) = self.whole()?;
        self.read(FormKind::Bytes, frame, fresh, whole.len());
        Ok(whole)
    }

    /// The bytes without counting a read: what the block's own forms are made from.
    fn whole(&self) -> Result<(Arc<[u8]>, Fresh), Stale> {
        match &self.born {
            Born::Bytes(bytes) => Ok((Arc::clone(bytes), Fresh::Held)),
            Born::Tokens(made) => {
                let now = self.encoders.encode.revision();
                if made.revision != now {
                    return Err(Stale { born: made.revision, now });
                }
                let (decoded, fresh) = self.bytes.get_or_make(now, || self.encoders.encode.decode(&made.value));
                Ok((decoded.value, fresh))
            }
        }
    }

    /// Its embedding under the current embedder, read in `frame`: made once from its bytes.
    pub fn embedding(&self, frame: u64) -> Result<Made<Arc<[f32]>>, EmbeddingRefused> {
        let (made, fresh) = self.embedding.try_get_or_make(self.encoders.embed.revision(), || {
            let (whole, _decoded_for_it) = self.whole().map_err(EmbeddingRefused::Stale)?;
            self.encoders.embed.embed(&whole).map_err(EmbeddingRefused::Embedder)
        })?;
        self.read(FormKind::Embedding, frame, fresh, made.value.len() * std::mem::size_of::<f32>());
        Ok(made)
    }

    /// Something expects to read `form` in `frame`; the cache reads it from [`Self::usage`].
    pub fn expect(&self, form: FormKind, frame: u64) {
        self.reads.expect(form, frame);
        self.tell(Entry { frame, change: Change::Expected(form), took: None, bytes: 0 });
        self.predict_children(form, frame, 1.0);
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

}

/// A block dies when its last holder lets go, and only then: its forms go with it, and its cache is told so it drops
/// the handle. Before that a form is never discarded; the pager moves it down the tiers and back (UNIFIED-PAGING).
impl Drop for MemoryBlock {
    fn drop(&mut self) {
        self.tell(Entry { frame: self.history.last_frame(), change: Change::Died, took: None, bytes: 0 });
    }
}

#[cfg(test)]
mod tests;
