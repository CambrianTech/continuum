//! The one index over the rings the node's channels keep (`continuum_frame_block::slots`): a camera's recent luma
//! ([`super::luma_ring`]), a voice's recent samples ([`super::voice_ring`]).
//!
//! What lies in a ring stays where its producer wrote it. Here is only which entries have been named, newest last, and an
//! edge that moves with each one, so whoever wants the next wakes on it and nobody polls. An entry handed out is held where it
//! lies for as long as the caller keeps it, and never copied. Whose eyes or ears it is for is checked at every handing over.
//! How a kind of channel is read when its reader falls behind is that kind's own (SAGE-MEDIA.md, "One subscription
//! mechanism, different delivery rules").

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use continuum_frame::{Generation, SourceId};
use parking_lot::Mutex;
use tokio::sync::Notify;
use uuid::Uuid;

use super::frame_block::{Close, Opening};

/// What one channel publishes: a camera, a screen, a voice, in the activity it is part of.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Publication {
    pub activity: Uuid,
    pub channel: Arc<str>,
}

/// A kind of ring: how its producer names an entry, and how one is held.
pub trait Kind: 'static {
    type Note: Copy + Send;
    type Reader: Clone + Send;
    type Held;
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
    pub(super) edge: Arc<Edge>,
}

#[derive(Default)]
pub(super) struct Edge {
    /// How many entries have been named for this binding of the publication.
    named: AtomicU64,
    /// The ring this edge was of is no longer the publication's: it closed, or a rebind replaced it.
    retired: AtomicBool,
    woken: Notify,
}

impl<K: Kind> Drop for Recent<K> {
    /// A ring leaves the index by close or by replacement; either way its waiters are told, so none waits on
    /// a ring that will name nothing more.
    fn drop(&mut self) {
        self.edge.retired.store(true, Ordering::Release);
        self.edge.woken.notify_waiters();
    }
}

/// The edge a reader waits on: it moves with each entry the producer names. It holds no lock and borrows
/// nothing, so a slow waiter never delays a producer. Not the entry.
#[derive(Clone)]
pub struct RingEdge(pub(super) Arc<Edge>);

impl RingEdge {
    /// How many entries have been named so far.
    pub fn named(&self) -> u64 {
        self.0.named.load(Ordering::Acquire)
    }

    /// Wait until more entries than `seen` have been named, and return the new count. `None` when this ring
    /// is no longer the publication's (it closed, or a resize or rebind replaced it): ask
    /// [`Rings::edge`] again for the ring it has now.
    pub async fn past(&self, seen: u64) -> Option<u64> {
        loop {
            // registered before the facts are read, so a note or a retirement in between still wakes this
            let woken = self.0.woken.notified();
            let named = self.named();
            if named > seen {
                return Some(named);
            }
            if self.0.retired.load(Ordering::Acquire) {
                return None;
            }
            woken.await;
        }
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
    /// Told that an entry was named, whichever publication's: a wake, never the entry.
    noted: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl<K: Kind> Default for Rings<K> {
    fn default() -> Self {
        Self { rings: Mutex::default(), noted: OnceLock::new() }
    }
}

/// The entries' wake has a hearer already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the rings already wake a hearer")]
pub struct HearerTaken;

impl<K: Kind> Rings<K> {
    /// A publication's ring was announced and mapped. A ring it had before (an earlier binding) is replaced.
    pub fn open(&self, of: Publication, ring: OpenedRing<K>) {
        let notes = VecDeque::with_capacity(usize::from(K::ring(&ring.reader).1));
        self.rings.lock().insert(of, Recent { ring, notes: Arc::new(Mutex::new(notes)), edge: Arc::default() });
    }

    /// The producer of `opening` closed. Only the ring of that opening is removed: a producer that closes after its
    /// replacement opened the publication's ring leaves that ring alone and is answered [`Close::Stale`],
    /// whatever binding the replacement announced. Entries already held stay mapped and valid.
    pub fn close(&self, of: &Publication, opening: Opening) -> Close {
        let mut rings = self.rings.lock();
        let close = opening.closes(rings.get(of).map(|recent| recent.ring.opened_by));
        if close == Close::Ended {
            rings.remove(of);
        }
        close
    }

    /// The producer of `opening` named an entry it wrote. False when the ring the publication has
    /// here now is not of that opening, or is of another binding than the note (none, or a
    /// replacement's): the note is dropped and indexes nothing.
    pub fn note(&self, of: &Publication, opening: Opening, note: K::Note) -> bool {
        let edge = {
            let rings = self.rings.lock();
            let Some(recent) = rings.get(of).filter(|recent| recent.ring.opened_by == opening) else { return false };
            let (binding, slots) = K::ring(&recent.ring.reader);
            if binding != K::of(&note) || K::slot(&note) >= slots {
                return false;
            }
            let mut notes = recent.notes.lock();
            // A slot holds one entry: a note for a slot written again replaces the one it overwrote. A normal lap replaces
            // the front in O(1). A held slot may deflect the writer, so retire only the actual slot it reused.
            if let Some(at) = notes.iter().position(|older| K::slot(older) == K::slot(&note)) {
                notes.remove(at);
            }
            notes.push_back(note);
            // Publish the cursor and its note together. Wake readers after unlock.
            recent.edge.named.fetch_add(1, Ordering::AcqRel);
            Arc::clone(&recent.edge)
        };
        // waiters are woken after the table is let go: nothing a waiter does can hold up a producer
        edge.woken.notify_waiters();
        if let Some(noted) = self.noted.get() {
            noted();
        }
        true
    }

    /// Wake `hearer` whenever an entry is named, on any publication. One hearer: the change monitor.
    pub fn hear(&self, hearer: impl Fn() + Send + Sync + 'static) -> Result<(), HearerTaken> {
        self.noted.set(Box::new(hearer)).map_err(|_| HearerTaken)
    }

    /// The publication's edge: see [`RingEdge`].
    pub fn edge(&self, ask: &Ask) -> Result<RingEdge, RingRefused> {
        ask.permitted()?;
        self.rings.lock().get(&ask.of).map(|recent| RingEdge(Arc::clone(&recent.edge))).ok_or(RingRefused::NoRing)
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
