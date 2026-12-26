//! Each video publication's recent low-resolution luma, where any reader in the core finds it (Joel,
//! 2026-12-24: "Keep low res y channel frames array small but available, maybe 5fps").
//!
//! The pixels stay in the publication's ring block (`continuum_frame_block::luma`), written by the bridge. This
//! is only the index over it: which entries the bridge has named, newest last, and an edge that moves with
//! each one, so a consumer that wants the edge (the change monitor) wakes on it and one that wants "what just
//! happened" reads on demand; neither polls, and neither touches a full frame. An entry handed out is held
//! where it lies for as long as the caller keeps it, and never copied here.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use continuum_frame::CaptureSeq;
use super::frame_block::{Close, LumaHeld, LumaReader, Opening};
use continuum_frame_block::luma::LumaNote;
use parking_lot::Mutex;
use tokio::sync::Notify;
use uuid::Uuid;

/// One video publication: a track of a call.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Publication {
    pub call: Uuid,
    pub track: Arc<str>,
}

/// A publication's ring as the bridge announced it.
pub struct OpenedRing {
    pub reader: LumaReader,
    /// About how many entries a second the bridge writes: with the ring's slots, the span it covers.
    pub per_second: u8,
    /// The opening of the frame block the announcing track reads: that track's one identity. Its notes are the
    /// only ones indexed here, and its close the only one that removes the ring.
    pub opened_by: Opening,
}

/// Why a viewer was not shown a publication's recent luma.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LumaRefused {
    #[error("the publication has no luma ring: its track closed, or its bridge announced none")]
    NoRing,
    #[error("no call audience is installed, so nobody can be shown a frame")]
    NoAudience,
    #[error("the viewer is not in the publication's call now")]
    NotInAudience,
}

struct Recent {
    ring: OpenedRing,
    /// The entries the bridge has named, oldest first: at most as many as the ring has slots.
    notes: VecDeque<LumaNote>,
    /// How many entries have ever been named here, counted with `notes`.
    noted: u64,
    edge: Arc<Edge>,
}

#[derive(Default)]
struct Edge {
    /// How many entries have been named for this binding of the publication.
    named: AtomicU64,
    /// The ring this edge was of is no longer the publication's: its track closed, or a rebind replaced it.
    retired: AtomicBool,
    woken: Notify,
}

impl Drop for Recent {
    /// A ring leaves the index by close or by replacement; either way its waiters are told, so none waits on
    /// a ring that will name nothing more.
    fn drop(&mut self) {
        self.edge.retired.store(true, Ordering::Release);
        self.edge.woken.notify_waiters();
    }
}

/// The edge a change monitor waits on: it moves with each entry the bridge names. It holds no lock and borrows
/// nothing, so a slow waiter never delays the bridge's reader or another track. Not the pixels; ask
/// [`LumaRings::newest`] or [`LumaRings::since`] for those.
#[derive(Clone)]
pub struct LumaEdge(Arc<Edge>);

impl LumaEdge {
    /// How many entries have been named so far.
    pub fn named(&self) -> u64 {
        self.0.named.load(Ordering::Acquire)
    }

    /// Wait until more entries than `seen` have been named, and return the new count. `None` when this ring
    /// is no longer the publication's (its track closed, or a resize or rebind replaced it): ask
    /// [`LumaRings::edge`] again for the ring it has now.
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

/// What a viewer asks for: whose eyes, which publication.
#[derive(Clone, Debug)]
pub struct LumaAsk {
    pub viewer: Uuid,
    pub of: Publication,
}

#[derive(Default)]
pub struct LumaRings {
    rings: Mutex<HashMap<Publication, Recent>>,
    /// Told that an entry was named, whichever publication's: a wake, never the entry.
    noted: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

/// The entries' wake has a hearer already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("the luma rings already wake a hearer")]
pub struct HearerTaken;

/// Where a reader of every publication left off in one of them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub opening: Opening,
    seq: Option<CaptureSeq>,
    noted: u64,
}

/// One publication's entries past a [`Cursor`].
pub struct Passed {
    pub of: Publication,
    pub cursor: Cursor,
    pub binding: (continuum_frame::SourceId, continuum_frame::Generation),
    pub geometry: continuum_frame::LumaGeometry,
    pub per_second: u8,
    reader: LumaReader,
    /// Oldest first. Named and not held: holding them keeps the bridge from writing their slots.
    notes: Vec<LumaNote>,
    /// Entries named since the cursor that the ring had already let go of.
    missed: u64,
}

impl Passed {
    /// Each entry in turn, held only while `see` reads it, with how many before it were gone. A reader that falls behind
    /// loses entries of its own; it never costs a camera one (Codex on #6618: a backlog held whole kept every slot of
    /// one camera through the reading of another).
    pub fn each(self, mut see: impl FnMut(&LumaHeld, u64)) {
        let mut missed = self.missed;
        for note in self.notes {
            match self.reader.hold(note) {
                Some(held) => see(&held, missed),
                None => missed += 1,
            }
        }
    }
}

impl LumaRings {
    /// A publication's ring was announced and mapped. A ring it had before (an earlier binding) is replaced.
    pub fn open(&self, of: Publication, ring: OpenedRing) {
        self.rings.lock().insert(of, Recent { ring, notes: VecDeque::new(), noted: 0, edge: Arc::default() });
    }

    /// The track of `opening` closed. Only a ring that track opened is removed: a track that closes after its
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

    /// The track of `opening` was told of an entry the bridge wrote. False when the ring the publication has
    /// here now is not one that track opened, or is of another binding than the note (none, or a
    /// replacement's): the note is dropped and indexes nothing.
    pub fn note(&self, of: &Publication, opening: Opening, note: LumaNote) -> bool {
        let edge = {
            let mut rings = self.rings.lock();
            let Some(recent) = rings
                .get_mut(of)
                .filter(|recent| recent.ring.opened_by == opening && recent.ring.reader.binding() == (note.source, note.generation))
            else {
                return false;
            };
            let slots = usize::from(recent.ring.reader.layout().geometry().slots.get());
            // a slot holds one entry: a note for a slot written again replaces the one it overwrote
            recent.notes.retain(|older| older.slot != note.slot);
            while recent.notes.len() >= slots {
                recent.notes.pop_front();
            }
            recent.notes.push_back(note);
            recent.noted += 1;
            Arc::clone(&recent.edge)
        };
        // waiters are woken after the table is let go: nothing a waiter does can hold up a track
        edge.named.fetch_add(1, Ordering::AcqRel);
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

    /// Every publication's entries past where `left` says its reader left off (`None`: never read). For the node's own
    /// reduction of them alone (`noticing`): it has no viewer to check, so nothing it says may carry a pixel, and what
    /// it says is told only to who is in the call then.
    pub(super) fn past(&self, left: impl Fn(&Publication) -> Option<Cursor>) -> Vec<Passed> {
        let rings = self.rings.lock();
        rings
            .iter()
            .map(|(of, recent)| {
                let opening = recent.ring.opened_by;
                let from = left(of).filter(|cursor| cursor.opening == opening).unwrap_or(Cursor { opening, seq: None, noted: 0 }); // unwrap_or: a ring its reader has not read is read from its start
                let notes: Vec<LumaNote> = recent.notes.iter().filter(|note| from.seq.is_none_or(|seq| note.entry.seq > seq)).copied().collect();
                let reader = &recent.ring.reader;
                Passed {
                    of: of.clone(),
                    cursor: Cursor { opening, seq: notes.last().map(|note| note.entry.seq).or(from.seq), noted: recent.noted },
                    binding: reader.binding(),
                    geometry: reader.layout().geometry(),
                    per_second: recent.ring.per_second,
                    missed: (recent.noted - from.noted).saturating_sub(notes.len() as u64),
                    reader: reader.clone(),
                    notes,
                }
            })
            .collect()
    }

    /// The publication's newest entries, newest first, at most `most`, each held where it lies. An entry the
    /// bridge has written over since its note is skipped. Checked now against the call's audience, like a
    /// full frame's planes.
    pub fn newest(&self, ask: &LumaAsk, most: usize) -> Result<Vec<LumaHeld>, LumaRefused> {
        self.held(ask, |notes| notes.iter().rev().take(most).copied().collect())
    }

    /// The publication's entries captured after `seq`, oldest first, each held where it lies.
    pub fn since(&self, ask: &LumaAsk, seq: CaptureSeq) -> Result<Vec<LumaHeld>, LumaRefused> {
        self.held(ask, |notes| notes.iter().filter(|note| note.entry.seq > seq).copied().collect())
    }

    /// The publication's edge: see [`LumaEdge`].
    pub fn edge(&self, ask: &LumaAsk) -> Result<LumaEdge, LumaRefused> {
        permitted(ask)?;
        self.rings.lock().get(&ask.of).map(|recent| LumaEdge(Arc::clone(&recent.edge))).ok_or(LumaRefused::NoRing)
    }

    fn held(&self, ask: &LumaAsk, pick: impl FnOnce(&VecDeque<LumaNote>) -> Vec<LumaNote>) -> Result<Vec<LumaHeld>, LumaRefused> {
        permitted(ask)?;
        self.read(&ask.of, pick)
    }

    /// The picked entries of a publication, each held where it lies; one the bridge wrote over is skipped.
    fn read(&self, of: &Publication, pick: impl FnOnce(&VecDeque<LumaNote>) -> Vec<LumaNote>) -> Result<Vec<LumaHeld>, LumaRefused> {
        // the table's lock is held only to pick notes and clone the reader's handle; holds are taken after it
        let (reader, picked) = {
            let rings = self.rings.lock();
            let recent = rings.get(of).ok_or(LumaRefused::NoRing)?;
            (recent.ring.reader.clone(), pick(&recent.notes))
        };
        Ok(picked.into_iter().filter_map(|note| reader.hold(note)).collect())
    }
}

fn permitted(ask: &LumaAsk) -> Result<(), LumaRefused> {
    match super::perception_registry::in_audience(ask.of.call, ask.viewer) {
        Some(true) => Ok(()),
        Some(false) => Err(LumaRefused::NotInAudience),
        None => Err(LumaRefused::NoAudience),
    }
}

/// The process's one index of luma rings: the bridge's reader writes it, perception reads it.
pub fn rings() -> &'static LumaRings {
    static GLOBAL: OnceLock<LumaRings> = OnceLock::new();
    GLOBAL.get_or_init(LumaRings::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::frame_block::open_luma;

    /// A ring's mapping held as the core holds one, with no board to claim on.
    const PAGES: continuum_blocks::fixtures::Pages = continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram);
    use continuum_frame::{CaptureTime, Generation, LumaEntry, LumaGeometry, SourceId};
    use continuum_frame_block::luma::{AnnouncedLuma, LumaWriter, NewLumaRing};
    use std::num::NonZeroU16;

    // what this catches: the index handing out an entry the bridge has written over (another capture's
    // bytes under an old note), growing past the ring, or reading after the track closed. A ring of two
    // written three times lists its two newest, newest first, each the bytes of its own capture; a watcher
    // sees the newest note without asking; after close the publication has no ring.
    #[tokio::test]
    async fn the_index_lists_what_the_ring_still_holds_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = LumaGeometry {
            width: NonZeroU16::new(4).unwrap(),
            height: NonZeroU16::new(2).unwrap(),
            slots: NonZeroU16::new(2).unwrap(),
        };
        let (path, source, generation) = (dir.path().join("luma"), SourceId(7), Generation(1));
        let mut writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).unwrap();
        let reader = open_luma(&PAGES, &AnnouncedLuma { path, source, generation, geometry }).unwrap();
        // two tracks, each the opening of its own frame block
        let size = std::num::NonZeroU32::new(8).zip(std::num::NonZeroU32::new(6)).unwrap();
        let track = || crate::media::frame_block::camera(source, size, 1).unwrap().opening();
        let (first, second) = (track(), track());

        let rings = LumaRings::default();
        let camera = || Publication { call: Uuid::from_u128(1), track: "camera".into() };
        let of = camera();
        rings.open(camera(), OpenedRing { reader, per_second: 5, opened_by: first });
        let edge = LumaEdge(Arc::clone(&rings.rings.lock().get(&of).unwrap().edge));
        let mut notes = Vec::new();
        for seq in 1..=3u64 {
            let entry = LumaEntry { seq: CaptureSeq(seq), captured_at: CaptureTime(seq * 200_000), full_frame: false };
            let note = writer.push(entry, |luma| luma.fill(seq as u8)).unwrap();
            assert!(rings.note(&of, first, note));
            notes.push(note);
        }
        assert_eq!(edge.named(), 3);
        // a note of another binding (an earlier one's, arriving late) indexes nothing and moves no edge, and
        // neither does one from a track that did not open this ring, though its binding is the same
        assert!(!rings.note(&of, first, LumaNote { generation: Generation(0), ..notes[2] }));
        assert!(!rings.note(&of, second, notes[2]));
        assert_eq!(edge.named(), 3);

        let all = |notes: &VecDeque<LumaNote>| notes.iter().rev().copied().collect::<Vec<_>>();
        let newest = rings.read(&of, all).unwrap();
        let shown: Vec<(u64, &[u8])> = newest.iter().map(|held| (held.entry().seq.0, held.luma())).collect();
        assert_eq!(shown, [(3, &[3u8; 8][..]), (2, &[2u8; 8][..])]);
        drop(newest);

        // regression for Codex's review at 61abbd9cf5: a waiter on a ring that a rebind replaced is told, and
        // does not wait for a ring that will name nothing more; entries it had not seen are still reported first
        let reopened = open_luma(&PAGES, &AnnouncedLuma { path: dir.path().join("luma"), source, generation, geometry }).unwrap();
        let waiting = tokio::spawn({
            let edge = edge.clone();
            async move { (edge.past(0).await, edge.past(3).await) }
        });
        rings.open(camera(), OpenedRing { reader: reopened, per_second: 5, opened_by: second });
        assert_eq!(waiting.await.unwrap(), (Some(3), None));
        for note in &notes[1..] {
            assert!(rings.note(&of, second, *note));
        }

        // regression for Codex's review of #6560 at cbf20690ab: an old track that closes after its replacement
        // opened must not take the replacement's ring with it. The two rings here are of ONE binding (the same
        // source and generation, as a reconnect can announce), which a close that named the binding could not
        // tell apart; and the late close is answered as stale, never passed over in silence.
        assert_eq!(rings.close(&of, first), Close::Stale);
        assert_eq!(rings.read(&of, all).map(|held| held.len()), Ok(2), "another track's close removes nothing");
        assert_eq!(rings.close(&of, second), Close::Ended);
        assert!(matches!(rings.read(&of, all), Err(LumaRefused::NoRing)));
        assert!(!rings.note(&of, second, notes[2]));
        assert_eq!(rings.close(&of, second), Close::Unshown);
    }
}
