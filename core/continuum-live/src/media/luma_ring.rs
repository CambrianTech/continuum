//! Each video publication's recent low-resolution luma, where any reader in the core finds it (Joel,
//! 2026-12-24: "Keep low res y channel frames array small but available, maybe 5fps").
//!
//! The pixels stay in the publication's ring block (`continuum_frame_block::luma`), written by the bridge. This
//! is only the index over it: which entries the bridge has named, newest last, and a watch that changes with
//! each one, so a consumer that wants the edge (the change monitor) wakes on it and one that wants "what just
//! happened" reads on demand; neither polls, and neither touches a full frame. An entry handed out is held
//! where it lies for as long as the caller keeps it, and never copied here.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, OnceLock};

use continuum_frame::CaptureSeq;
use continuum_frame_block::luma::{LumaHeld, LumaNote, LumaReader};
use parking_lot::Mutex;
use tokio::sync::watch;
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
    newest: watch::Sender<Option<LumaNote>>,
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
}

impl LumaRings {
    /// A publication's ring was announced and mapped. A ring it had before (an earlier binding) is replaced.
    pub fn open(&self, of: Publication, ring: OpenedRing) {
        let (newest, _) = watch::channel(None);
        self.rings.lock().insert(of, Recent { ring, notes: VecDeque::new(), newest });
    }

    /// The publication's track closed: its ring is no longer read. Entries already held stay mapped and valid.
    pub fn close(&self, of: &Publication) {
        self.rings.lock().remove(of);
    }

    /// The bridge wrote an entry. False when the publication has no ring here (the note is dropped).
    pub fn note(&self, of: &Publication, note: LumaNote) -> bool {
        let mut rings = self.rings.lock();
        let Some(recent) = rings.get_mut(of) else { return false };
        let slots = usize::from(recent.ring.reader.layout().geometry().slots.get());
        // an entry's slot holds one entry: a note for a slot written again replaces the one it overwrote
        recent.notes.retain(|older| older.slot != note.slot);
        while recent.notes.len() >= slots {
            recent.notes.pop_front();
        }
        recent.notes.push_back(note);
        recent.newest.send_replace(Some(note));
        true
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

    /// Changes with each entry the bridge names: the edge a change monitor waits on. Not the pixels; ask
    /// [`Self::newest`] for those.
    pub fn watch(&self, ask: &LumaAsk) -> Result<watch::Receiver<Option<LumaNote>>, LumaRefused> {
        permitted(ask)?;
        self.rings.lock().get(&ask.of).map(|recent| recent.newest.subscribe()).ok_or(LumaRefused::NoRing)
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
    use continuum_frame::{CaptureTime, Generation, LumaEntry, LumaGeometry, SourceId};
    use continuum_frame_block::luma::{AnnouncedLuma, LumaWriter, NewLumaRing};
    use std::num::NonZeroU16;

    // what this catches: the index handing out an entry the bridge has written over (another capture's
    // bytes under an old note), growing past the ring, or reading after the track closed. A ring of two
    // written three times lists its two newest, newest first, each the bytes of its own capture; a watcher
    // sees the newest note without asking; after close the publication has no ring.
    #[test]
    fn the_index_lists_what_the_ring_still_holds_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let geometry = LumaGeometry {
            width: NonZeroU16::new(4).unwrap(),
            height: NonZeroU16::new(2).unwrap(),
            slots: NonZeroU16::new(2).unwrap(),
        };
        let (path, source, generation) = (dir.path().join("luma"), SourceId(7), Generation(1));
        let mut writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).unwrap();
        let reader = LumaReader::open(AnnouncedLuma { path, source, generation, geometry }).unwrap();

        let rings = LumaRings::default();
        let of = Publication { call: Uuid::from_u128(1), track: "camera".into() };
        rings.open(of.clone(), OpenedRing { reader, per_second: 5 });
        let seen = rings.rings.lock().get(&of).map(|recent| recent.newest.subscribe()).unwrap();
        for seq in 1..=3u64 {
            let entry = LumaEntry { seq: CaptureSeq(seq), captured_at: CaptureTime(seq * 200_000), full_frame: false };
            let note = writer.push(entry, |luma| luma.fill(seq as u8)).unwrap();
            assert!(rings.note(&of, note));
        }
        assert_eq!(seen.borrow().map(|note| note.entry.seq), Some(CaptureSeq(3)));

        let all = |notes: &VecDeque<LumaNote>| notes.iter().rev().copied().collect::<Vec<_>>();
        let newest = rings.read(&of, all).unwrap();
        let shown: Vec<(u64, &[u8])> = newest.iter().map(|held| (held.entry().seq.0, held.luma())).collect();
        assert_eq!(shown, [(3, &[3u8; 8][..]), (2, &[2u8; 8][..])]);
        drop(newest);

        rings.close(&of);
        assert!(matches!(rings.read(&of, all), Err(LumaRefused::NoRing)));
        assert!(!rings.note(&of, LumaNote { source, generation, slot: 0, entry: LumaEntry { seq: CaptureSeq(4), captured_at: CaptureTime(0), full_frame: false } }));
    }
}
