//! A memory block (CONTINUUM-ENGINE.md §6, "The block owns its forms" and "Born in one form, the rest on request"):
//! one occurrence's content as an object that owns every form of it. It is born in the form it arrived in (a tool
//! result or a message as bytes, her generated span as token ids) and makes each other form from that one the first
//! time something reads it, keeping it while its tier keeps it. Text is a form for readers only: the engine reads
//! `tokens()`, recall reads `embedding()`, and neither passes through a string. Making a form ahead of need is the
//! same accessor called earlier, or the block told when it will be read ([`MemoryBlock::foresee`]). Holders share a
//! block by `Arc`; nothing outside it keeps a table about it.

use std::num::NonZeroUsize;
use std::sync::{Arc, Weak};

mod encoders;
mod form;
mod home;
mod history;
mod library;
mod paged;
mod reads;
mod tree;
mod watch;
mod worth;

pub use encoders::{Embed, EmbedRefused, Encode, EncodeRefused, Revision};
pub use form::Made;
pub use continuum_blocks::Regions;
pub use home::PlaceRefused;
pub use history::{Cost, Entry, Kind, Origin};
pub use library::{Found, Library};
pub use reads::{FormKind, Reads, Usage};
pub use watch::{Change, Watch};
pub use tree::Predicted;
pub use worth::{NextRead, Worth};

use continuum_blocks::slab::Slab;

use crate::cause::{ContentHash, ElementId};
use form::{Form, Fresh, Unmade};
use home::{Home, Stored};
use history::History;
use tree::Tree;

/// The form a block was born in: its source of truth, held for the block's life.
#[derive(Clone)]
pub enum Born {
    Bytes(Made<u8>),
    Tokens(Made<i32>),
}

/// A token-born block read under a tokenizer it was not born under: its ids mean nothing there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stale {
    pub born: Revision,
    pub now: Revision,
}

/// Why a form was not read.
#[derive(Clone, Debug)]
pub enum FormRefused {
    Stale(Stale),
    /// The tokenizer refused to make it.
    Encoder(EncodeRefused),
    /// It found no place to live.
    Place(PlaceRefused),
}

impl FormRefused {
    fn unmade(unmade: Unmade<EncodeRefused>) -> Self {
        match unmade {
            Unmade::Maker(refused) => Self::Encoder(refused),
            Unmade::Place(refused) => Self::Place(refused),
        }
    }
}

/// Why a block's embedding was not made.
#[derive(Clone, Debug)]
pub enum EmbeddingRefused {
    Form(FormRefused),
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
    /// The block it is born under: its forms live in that block's region and move with it. None for a root.
    pub under: Option<Arc<MemoryBlock>>,
    pub encoders: Encoders,
    pub regions: Arc<dyn Regions>,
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
    bytes: Form<u8>,
    tokens: Form<i32>,
    embedding: Form<f32>,
    reads: Reads,
    encoders: Encoders,
    regions: Arc<dyn Regions>,
    /// The region its children's forms (and its own, as a root) are packed into.
    home: Home,
    /// The parent it was born under, whose home holds its forms while it lives.
    under: Weak<MemoryBlock>,
    tree: Tree,
}

/// A block as its identity: its occurrence, where it came from and the content it holds, never its forms.
impl std::fmt::Debug for MemoryBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryBlock").field("id", &self.id).field("origin", &self.origin).field("content", &self.content).finish()
    }
}

impl MemoryBlock {
    /// A block born as bytes: a tool result, a message, a file revision.
    pub fn from_bytes(birth: Birth, bytes: &[u8]) -> Result<Arc<Self>, PlaceRefused> {
        let home = Home::new(birth.id);
        let stored = Self::place_in(birth.under.as_deref(), &home, birth.regions.as_ref(), bytes)?;
        Ok(Self::born(birth, home, ContentHash::of_bytes(bytes), Born::Bytes(Made::new(Revision(0), stored))))
    }

    /// A block born as token ids under the encoder's current revision: her generated span.
    pub fn from_tokens(birth: Birth, ids: &[i32]) -> Result<Arc<Self>, PlaceRefused> {
        let revision = birth.encoders.encode.revision();
        let home = Home::new(birth.id);
        let stored = Self::place_in(birth.under.as_deref(), &home, birth.regions.as_ref(), ids)?;
        Ok(Self::born(birth, home, ContentHash::of_tokens(revision.0, ids), Born::Tokens(Made::new(revision, stored))))
    }

    /// Place items in the home of `under` if born under one, else in `own`.
    fn place_in<E: bytemuck::Pod>(under: Option<&MemoryBlock>, own: &Home, regions: &dyn Regions, items: &[E]) -> Result<Stored<E>, PlaceRefused> {
        match under {
            Some(parent) => parent.home.put(regions, items),
            None => own.put(regions, items),
        }
    }

    /// Place a form it made: beside its siblings in its parent's home while that parent lives, else in its own.
    fn place<E: bytemuck::Pod>(&self, items: &[E]) -> Result<Stored<E>, PlaceRefused> {
        Self::place_in(self.under.upgrade().as_deref(), &self.home, self.regions.as_ref(), items)
    }

    fn born(birth: Birth, home: Home, content: ContentHash, born: Born) -> Arc<Self> {
        let Birth { id, origin, under, encoders, regions, cache, frame, keep } = birth;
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
            reads: Reads::default(),
            encoders,
            regions,
            home,
            under: under.as_ref().map_or_else(Weak::new, Arc::downgrade),
            tree: Tree::default(),
        });
        block.tell(Entry { frame, change: Change::Born, took: None, bytes: 0 });
        if let Some(parent) = under {
            parent.adopt(Arc::clone(&block));
        }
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
        self.touched(frame);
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
    /// (as it measured), weighed by how likely and discounted by how soon its next read is, per byte it holds. The
    /// cache orders by this.
    pub fn worth(&self, form: FormKind, now: u64) -> Worth {
        let made = self.history.form_cost(form);
        let usage = self.reads.usage(form);
        let (next, likely) = self.next_read(form, usage);
        match made.makes {
            0 => Worth(0.0), // never made here: nothing to save by keeping it (a born form is its source, not a copy)
            n => worth::of(made.making.div_f64(n as f64).mul_f64(likely), made.bytes / n as usize, next, now),
        }
    }

    /// When `form` is read next and how likely, by the best evidence it has, in order: something told it the frame,
    /// else its parents predicted one, else its own cadence, else nothing is known.
    fn next_read(&self, form: FormKind, usage: Usage) -> (NextRead, f64) {
        if let Some(at) = usage.expected {
            return (NextRead::Expected(at), 1.0);
        }
        if let Some(predicted) = self.prediction(form) {
            return (NextRead::Expected(predicted.frame), predicted.likely);
        }
        match usage.last {
            Some(last) => (NextRead::Cadence { born: self.history.born(), last, reads: usage.reads }, 1.0),
            None => (NextRead::Unknown, 1.0),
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

    /// The regions it is home to: what the pager moves when it moves this subtree.
    pub fn regions(&self) -> Vec<Arc<Slab<ElementId>>> {
        self.home.slabs()
    }

    /// Read its token ids under the current tokenizer where they lie, in `frame`: born ones as they are, else encoded
    /// once and placed beside its siblings.
    pub fn tokens<R>(&self, frame: u64, read: impl FnOnce(&[i32]) -> R) -> Result<R, FormRefused> {
        let now = self.encoders.encode.revision();
        let (made, fresh) = match &self.born {
            Born::Tokens(made) if made.revision == now => {
                let held = made.clone();
                (held, Fresh::Held)
            }
            Born::Tokens(made) => return Err(FormRefused::Stale(Stale { born: made.revision, now })),
            Born::Bytes(bytes) => self
                .tokens
                .get_or_make(now, || bytes.read(|bytes| self.encoders.encode.encode(bytes)), |ids| self.place(ids))
                .map_err(FormRefused::unmade)?,
        };
        self.read(FormKind::Tokens, frame, fresh, made.bytes());
        Ok(made.read(read))
    }

    /// Its ids as born and the tokenizer revision they were born under, for a store that keeps the block across a
    /// restart (her saved view): a keeping, not a use, so no frame and no read recorded. `None` for a block born as
    /// bytes, whose token form is remade from them.
    pub fn born_tokens<R>(&self, keep: impl FnOnce(Revision, &[i32]) -> R) -> Option<R> {
        match &self.born {
            Born::Tokens(made) => Some(made.read(|ids| keep(made.revision, ids))),
            Born::Bytes(_) => None,
        }
    }

    /// Read its bytes where they lie, in `frame`, for something that needs them (a person, a text tool, the embedder):
    /// born ones as they are, else decoded once.
    pub fn bytes<R>(&self, frame: u64, read: impl FnOnce(&[u8]) -> R) -> Result<R, FormRefused> {
        let (whole, fresh) = self.whole()?;
        self.read(FormKind::Bytes, frame, fresh, whole.bytes());
        Ok(whole.read(read))
    }

    /// The bytes without counting a read: what the block's own forms are made from.
    fn whole(&self) -> Result<(Made<u8>, Fresh), FormRefused> {
        match &self.born {
            Born::Bytes(bytes) => Ok((bytes.clone(), Fresh::Held)),
            Born::Tokens(made) => {
                let now = self.encoders.encode.revision();
                if made.revision != now {
                    return Err(FormRefused::Stale(Stale { born: made.revision, now }));
                }
                self.bytes
                    .get_or_make(now, || made.read(|ids| self.encoders.encode.decode(ids)), |bytes| self.place(bytes))
                    .map_err(FormRefused::unmade)
            }
        }
    }

    /// Read its embedding under the current embedder where it lies, in `frame`: made once from its bytes.
    pub fn embedding<R>(&self, frame: u64, read: impl FnOnce(&[f32]) -> R) -> Result<R, EmbeddingRefused> {
        let (made, fresh) = self
            .embedding
            .get_or_make(
                self.encoders.embed.revision(),
                || {
                    let (whole, _decoded_for_it) = self.whole().map_err(EmbeddingRefused::Form)?;
                    whole.read(|bytes| self.encoders.embed.embed(bytes)).map_err(EmbeddingRefused::Embedder)
                },
                |vector| self.place(vector),
            )
            .map_err(|unmade| match unmade {
                Unmade::Maker(refused) => refused,
                Unmade::Place(refused) => EmbeddingRefused::Form(FormRefused::Place(refused)),
            })?;
        self.read(FormKind::Embedding, frame, fresh, made.bytes());
        Ok(made.read(read))
    }

/// Something expects to read `form` in `frame`; the cache reads it from [`Self::usage`].
    pub fn foresee(&self, form: FormKind, frame: u64) {
        self.reads.foresee(form, frame);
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
            // K/V rows: held if the adapter has published a Kv form under this block's current layout+prefix revision.
            // The Extent adapter (fork side) reports kv_revision; here we check FormKind::Kv via the adapter's handle.
            (FormKind::Kv, _) => {
                // Placeholder: true if any Kv form is stored. The full holds check delegates to the Extent adapter
                // which tracks layout fingerprint + prefix hash per block. This stub allows compilation until the
                // adapter hook is wired in fork side.
                false
            }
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
