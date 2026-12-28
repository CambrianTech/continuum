//! The one index over the rings the node's channels keep (`continuum_frame_block::slots`): a camera's recent luma
//! ([`super::luma_ring`]), a voice's recent samples ([`super::voice_ring`]).
//!
//! What lies in a ring stays where its producer wrote it. Here is only which entries have been named, newest last, and each
//! ring's [`Mark`], a SAGE state that moves with every one: whoever watches a channel is a component woken by it, once however
//! many were named meanwhile, and nobody polls. An entry handed out is held where it
//! lies for as long as the caller keeps it, and never copied. Whose eyes or ears it is for is checked at every handing over.
//! How a kind of channel is read when its reader falls behind is that kind's own (SAGE-MEDIA.md, "One subscription
//! mechanism, different delivery rules").

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use continuum_flow::dataflow::{Reader, TopicName};
use continuum_frame::{CaptureTime, Generation, SourceId};
use continuum_sage::component::Source;
use parking_lot::Mutex;
use uuid::Uuid;

use super::frame_block::{Close, Opening};
use super::openings::{ChannelKind, Offered};

/// What one channel publishes: a camera, a screen, a voice, in the activity it is part of.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Publication {
    pub activity: Uuid,
    pub channel: Arc<str>,
}

/// A kind of ring: how its producer names an entry, and how one is held.
pub trait Kind: 'static {
    type Note: Copy + Send;
    type Reader: Clone + Send;
    type Held;
    /// What the producer says beside its entries, kept with them: a voice's words.
    type Beside: Default + Send;
    /// How the producer's clock lies on this node's, for a kind whose entries are compared across producers: `()` for one
    /// whose are not.
    type Clock: Copy + Send;
    const CHANNEL: ChannelKind;
    /// When the entry the note names was captured, on its producer's clock.
    fn captured(note: &Self::Note) -> CaptureTime;
    fn slot(note: &Self::Note) -> u16;
    /// Which binding of which source the note is of.
    fn of(note: &Self::Note) -> (SourceId, Generation);
    /// Which binding the ring is, and how many slots it has.
    fn ring(reader: &Self::Reader) -> ((SourceId, Generation), u16);
    /// The entry the note names, held where it lies; `None` once it is written over.
    fn hold(reader: &Self::Reader, note: Self::Note) -> Option<Self::Held>;
}

/// A publication's ring as its producer announced it.
pub struct OpenedRing<K: Kind> {
    pub reader: K::Reader,
    /// About how many entries a second the producer writes: with the ring's slots, the time it covers.
    pub per_second: u8,
    /// The opening it is of, the producer's one identity. Its notes are the only ones indexed here, and its close
    /// the only one that removes the ring.
    pub opened_by: Opening,
    pub clock: K::Clock,
}

/// Why nothing of a publication was handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RingRefused {
    #[error("the publication is of another activity")]
    WrongRoom,
    #[error("the publication has no such ring: it closed, or its producer announced none")]
    NoRing,
    #[error("no audience is installed, so nobody can be shown or told anything")]
    NoAudience,
    #[error("the reader is not in the publication's activity now")]
    NotInAudience,
}

/// The entries a producer has named, oldest first: at most as many as the ring has slots.
pub(super) type Notes<K> = Arc<Mutex<VecDeque<<K as Kind>::Note>>>;

pub(super) struct Recent<K: Kind> {
    pub(super) ring: OpenedRing<K>,
    pub(super) notes: Notes<K>,
    pub(super) beside: Arc<Mutex<K::Beside>>,
    marks: Marks,
}

/// How far a ring has come: the state its watchers are woken by. Never the entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    /// How many entries have been named for this binding of the publication.
    pub named: u64,
    /// False once the ring is no longer the publication's: it closed, or a resize or rebind replaced it. The last mark.
    pub open: bool,
}

const MARK: TopicName = TopicName("live/ring/mark");

/// The writer of a [`Mark`], and how many entries it has said were named.
struct Marks {
    said: Source<Mark>,
    named: u64,
}

impl Marks {
    /// Nothing named yet, and said so: whoever reads it finds a mark.
    fn new(name: &str) -> Self {
        let mut said = Source::unnamed(MARK, name);
        said.say(Mark { named: 0, open: true });
        Self { said, named: 0 }
    }

    /// One more was named. Saying waits on nobody.
    fn another(&mut self) {
        self.named += 1;
        self.said.say(Mark { named: self.named, open: true });
    }
}

impl<K: Kind> Recent<K> {
    pub(super) fn edge(&self) -> RingEdge {
        RingEdge(self.marks.said.reader())
    }

    pub(super) fn named(&self) -> u64 {
        self.marks.named
    }
}

impl<K: Kind> Drop for Recent<K> {
    /// A ring leaves the index by close or by replacement; either way its watchers are told, so none waits on
    /// a ring that will name nothing more.
    fn drop(&mut self) {
        self.marks.said.say(Mark { named: self.marks.named, open: false });
    }
}

/// A ring's marks as a watcher reads them. It holds no lock and borrows nothing, so a slow watcher never delays a producer.
#[derive(Clone)]
pub struct RingEdge(Reader<Mark>);

impl RingEdge {
    /// The newest mark.
    pub fn mark(&self) -> Mark {
        self.0.latest().map_or(Mark { named: 0, open: true }, |newest| *newest.value) // map_or: a ring says its first mark as it opens, so a reader of one always finds it
    }

    /// How many entries have been named so far.
    pub fn named(&self) -> u64 {
        self.mark().named
    }

    /// For a component to be woken by.
    pub fn reader(&self) -> Reader<Mark> {
        self.0.clone()
    }

    /// Wait until more entries than `seen` have been named, and return the new count. `None` when this ring
    /// is no longer the publication's: ask [`Rings::edge`] again for the ring it has now.
    pub async fn past(&self, seen: u64) -> Option<u64> {
        let told = self.reader().wait_for(|mark| mark.named > seen || !mark.open).await.ok()?;
        (told.value.named > seen).then_some(told.value.named)
    }
}

/// What a reader asks for: whose eyes or ears, which publication.
#[derive(Clone, Debug)]
pub struct Ask {
    pub reader: Uuid,
    pub of: Publication,
}

impl Ask {
    /// Checked at every handing over, never once for a subscription's life.
    pub(super) fn permitted(&self) -> Result<(), RingRefused> {
        match super::perception_registry::in_audience(self.of.activity, self.reader) {
            Some(true) => Ok(()),
            Some(false) => Err(RingRefused::NotInAudience),
            None => Err(RingRefused::NoAudience),
        }
    }
}

pub struct Rings<K: Kind> {
    pub(super) rings: Mutex<HashMap<Publication, Recent<K>>>,
    /// Moves with every entry named, whichever publication's: a wake for who reads them all.
    any: Mutex<Marks>,
    /// Moves with every ring opened or closed: a wake for who asked for channels that begin later.
    offered: Mutex<Marks>,
}

impl<K: Kind> Default for Rings<K> {
    fn default() -> Self {
        Self { rings: Mutex::default(), any: Mutex::new(Marks::new("live-rings")), offered: Mutex::new(Marks::new("live-rings-offered")) }
    }
}

impl<K: Kind> Rings<K> {
    /// A publication's ring was announced and mapped. A ring it had before (an earlier binding) is replaced.
    pub fn open(&self, of: Publication, ring: OpenedRing<K>) {
        self.rings.lock().insert(of, Self::recent(ring));
        self.offered.lock().another();
    }

    /// Open `of`'s ring unless the publication has one: whoever is heard or seen under it stays. The ring is given back
    /// when it was not opened.
    pub fn open_free(&self, of: Publication, ring: OpenedRing<K>) -> Result<(), OpenedRing<K>> {
        match self.rings.lock().entry(of) {
            std::collections::hash_map::Entry::Occupied(_) => return Err(ring),
            std::collections::hash_map::Entry::Vacant(free) => free.insert(Self::recent(ring)),
        };
        self.offered.lock().another();
        Ok(())
    }

    fn recent(ring: OpenedRing<K>) -> Recent<K> {
        let notes = VecDeque::with_capacity(usize::from(K::ring(&ring.reader).1));
        Recent { ring, notes: Arc::new(Mutex::new(notes)), beside: Arc::default(), marks: Marks::new("live-ring") }
    }

    /// The producer of `opening` closed. Only the ring of that opening is removed: a producer that closes after its
    /// replacement opened the publication's ring leaves that ring alone and is answered [`Close::Stale`],
    /// whatever binding the replacement announced. Entries already held stay mapped and valid.
    pub fn close(&self, of: &Publication, opening: Opening) -> Close {
        let mut rings = self.rings.lock();
        let close = opening.closes(rings.get(of).map(|recent| recent.ring.opened_by));
        let ended = (close == Close::Ended).then(|| rings.remove(of));
        drop(rings);
        if ended.is_some() {
            self.offered.lock().another(); // after the table is let go
        }
        close
    }

    /// The producer of `opening` named an entry it wrote. False when the ring the publication has
    /// here now is not of that opening, or is of another binding than the note (none, or a
    /// replacement's): the note is dropped and indexes nothing.
    pub fn note(&self, of: &Publication, opening: Opening, note: K::Note) -> bool {
        {
            let mut rings = self.rings.lock();
            let Some(recent) = rings.get_mut(of).filter(|recent| recent.ring.opened_by == opening) else { return false };
            let (binding, slots) = K::ring(&recent.ring.reader);
            if binding != K::of(&note) || K::slot(&note) >= slots {
                return false;
            }
            {
                let mut notes = recent.notes.lock();
                // A slot holds one entry: a note for a slot written again replaces the one it overwrote. A normal lap replaces
                // the front in O(1). A held slot may deflect the writer, so retire only the actual slot it reused.
                if let Some(at) = notes.iter().position(|older| K::slot(older) == K::slot(&note)) {
                    notes.remove(at);
                }
                notes.push_back(note);
            }
            recent.marks.another(); // after the note is there to read: a mark never runs ahead of its entries
        }
        self.any.lock().another();
        true
    }

    /// For a component that reads every publication to be woken by: the change monitor.
    pub fn any(&self) -> Reader<Mark> {
        self.any.lock().said.reader()
    }

    /// Woken when what the rings offer changes: a ring opened, or one closed.
    pub fn offered(&self) -> Reader<Mark> {
        self.offered.lock().said.reader()
    }

    /// Every channel offered now, as its ring stands.
    pub fn channels(&self) -> Vec<Offered> {
        let channel = |(of, recent): (&Publication, &Recent<K>)| {
            Offered { of: of.clone(), kind: K::CHANNEL, opening: recent.ring.opened_by, newest: recent.notes.lock().back().map(K::captured) }
        };
        self.rings.lock().iter().map(channel).collect()
    }

    /// The publication's edge: see [`RingEdge`].
    pub fn edge(&self, ask: &Ask) -> Result<RingEdge, RingRefused> {
        ask.permitted()?;
        self.rings.lock().get(&ask.of).map(Recent::edge).ok_or(RingRefused::NoRing)
    }

    /// The picked entries of what `ask` names, each held where it lies, for a reader who is in its audience now.
    pub(super) fn held(&self, ask: &Ask, pick: impl FnOnce(&VecDeque<K::Note>) -> Vec<K::Note>) -> Result<Vec<K::Held>, RingRefused> {
        ask.permitted()?;
        self.read(&ask.of, pick)
    }

    /// The picked entries of a publication, each held where it lies; one the producer wrote over is skipped.
    pub(super) fn read(&self, of: &Publication, pick: impl FnOnce(&VecDeque<K::Note>) -> Vec<K::Note>) -> Result<Vec<K::Held>, RingRefused> {
        // the locks are held only to pick notes and clone the reader's handle; holds are taken after them
        let (reader, picked) = {
            let rings = self.rings.lock();
            let recent = rings.get(of).ok_or(RingRefused::NoRing)?;
            let picked = pick(&recent.notes.lock());
            (recent.ring.reader.clone(), picked)
        };
        Ok(picked.into_iter().filter_map(|note| K::hold(&reader, note)).collect())
    }
}
