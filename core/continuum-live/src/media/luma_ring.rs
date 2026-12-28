//! Each video publication's recent low-resolution luma, where any reader in the core finds it (Joel,
//! 2026-12-24: "Keep low res y channel frames array small but available, maybe 5fps").
//!
//! The pixels stay in the publication's ring block (`continuum_frame_block::luma`), written by the bridge. This
//! is only the index over it: which entries the bridge has named, newest last, and an edge that moves with
//! each one, so a consumer that wants the edge (the change monitor) wakes on it and one that wants "what just
//! happened" reads on demand; neither polls, and neither touches a full frame. An entry handed out is held
//! where it lies for as long as the caller keeps it, and never copied here.

use std::collections::VecDeque;
use std::sync::OnceLock;

use continuum_frame::{CaptureSeq, CaptureTime, Generation, SourceId};
use continuum_frame_block::luma::LumaNote;

use super::frame_block::{LumaHeld, LumaReader, Opening};
use super::openings::ChannelKind;
use super::rings::{Ask, Kind, Publication, RingEdge, RingRefused, Rings};

/// The kind of ring a camera's recent luma is.
pub struct Luma;

/// A single rendezvous per publication, only while a look awaits full planes.
/// No reader owns a frame, and closing the ring closes the outstanding edge.
#[derive(Default)]
pub struct Full(Option<continuum_sage::component::Source<continuum_frame::FrameId>>);

impl Rings<Luma> {
    pub(super) fn next_surface(&self, of: &Publication, opening: Opening) -> Option<continuum_flow::dataflow::Reader<continuum_frame::FrameId>> {
        let rings = self.rings.lock();
        let recent = rings.get(of).filter(|r| r.ring.opened_by == opening)?;
        let mut full = recent.beside.lock();
        let source = full.0.get_or_insert_with(|| continuum_sage::component::Source::unnamed(
            continuum_flow::dataflow::TopicName("live/camera/surface"), "live.camera.surface",
        ));
        Some(source.reader())
    }

    /// Only after every offered viewer can acquire it. Notify outside the index lock.
    pub(super) fn delivered(&self, of: &Publication, opening: Opening, id: continuum_frame::FrameId) {
        let waiting = self.rings.lock().get(of)
            .filter(|r| r.ring.opened_by == opening)
            .and_then(|r| r.beside.lock().0.take());
        if let Some(mut edge) = waiting {
            edge.say(id);
        }
    }
}

impl Kind for Luma {
    type Note = LumaNote;
    type Reader = LumaReader;
    type Held = LumaHeld;
    type Beside = Full;
    type Clock = ();
    const CHANNEL: ChannelKind = ChannelKind::Camera;

    fn captured(note: &LumaNote) -> CaptureTime {
        note.entry.captured_at
    }

    fn slot(note: &LumaNote) -> u16 {
        note.slot
    }

    fn of(note: &LumaNote) -> (SourceId, Generation) {
        (note.source, note.generation)
    }

    fn ring(reader: &LumaReader) -> ((SourceId, Generation), u16) {
        (reader.binding(), reader.layout().geometry().slots.get())
    }

    fn hold(reader: &LumaReader, note: LumaNote) -> Option<LumaHeld> {
        reader.hold(note)
    }
}

pub type LumaRings = Rings<Luma>;

/// A time interval on the producer clock and the minimum distance between
/// chosen captures. Newest wins when several captures fall within one gap.
pub struct LumaWindow {
    pub interval: std::ops::RangeInclusive<CaptureTime>,
    pub spacing: std::time::Duration,
    pub most: usize,
}

impl LumaWindow {
    fn pick(&self, notes: &VecDeque<LumaNote>) -> Vec<LumaNote> {
        let mut later: Option<CaptureTime> = None;
        notes.iter().rev().filter(|note| {
            let at = note.entry.captured_at;
            if !self.interval.contains(&at) {
                return false;
            }
            if let Some(end) = later {
                let Some(gap) = end.0.checked_sub(at.0) else { return false };
                if std::time::Duration::from_micros(gap) < self.spacing {
                    return false;
                }
            }
            later = Some(at);
            true
        }).take(self.most).copied().collect()
    }
}

/// Independent cursor per viewer. The edge and capture times are shared,
/// and an idle watcher pins neither a slot nor the mapping.
pub struct LumaWatch<'a> {
    rings: &'a LumaRings,
    ask: Ask,
    opening: Opening,
    edge: RingEdge,
    seen: u64,
    last: Option<CaptureTime>,
}

impl LumaWatch<'_> {
    /// A worker can change its requested cadence on every read. A slow
    /// worker goes directly to the newest frame, without catching up on
    /// intervening pixels. A retired publication ends the subscription.
    pub async fn next(&mut self, spacing: std::time::Duration) -> Result<LumaHeld, RingRefused> {
        // Only a delivered frame commits the cursor. A change of focus can cancel this wait.
        let mut scanned = self.seen;
        loop {
            self.edge.past(scanned).await.ok_or(RingRefused::NoRing)?;
            self.ask.permitted()?;
            let (reader, note) = {
                let rings = self.rings.rings.lock();
                let recent = rings.get(&self.ask.of).ok_or(RingRefused::NoRing)?;
                if recent.ring.opened_by != self.opening {
                    return Err(RingRefused::NoRing);
                }
                scanned = self.edge.named();
                let note = *recent.notes.lock().back().ok_or(RingRefused::NoRing)?;
                if let Some(last) = self.last {
                    let Some(gap) = note.entry.captured_at.0.checked_sub(last.0) else { continue };
                    if std::time::Duration::from_micros(gap) < spacing {
                        continue;
                    }
                }
                (recent.ring.reader.clone(), note)
            };
            if let Some(held) = reader.hold(note) {
                self.seen = scanned;
                self.last = Some(note.entry.captured_at);
                return Ok(held);
            }
        }
    }
}

/// A scheduled glance holds only capture descriptors. Taking a sample later
/// borrows one still-resident Y plane, never a replacement at the same slot.
pub struct Glance {
    ask: Ask,
    opening: Opening,
    newest_first: Vec<LumaNote>,
}

impl Glance {
    fn take(&mut self, reader: &LumaReader) -> Option<LumaHeld> {
        while let Some(note) = self.newest_first.pop() {
            if let Some(held) = reader.hold(note) {
                return Some(held);
            }
        }
        None
    }
}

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

impl Rings<Luma> {
    /// Bind to the same opening that supplied the camera descriptor.
    pub fn watch(&self, ask: Ask, opening: Opening) -> Result<LumaWatch<'_>, RingRefused> {
        ask.permitted()?;
        let rings = self.rings.lock();
        let recent = rings.get(&ask.of).filter(|r| r.ring.opened_by == opening).ok_or(RingRefused::NoRing)?;
        Ok(LumaWatch { rings: self, ask, opening, edge: recent.edge(), seen: 0, last: None })
    }

    /// Select across history without pinning any of the decoder's slots.
    pub fn glance(&self, ask: Ask, window: &LumaWindow) -> Result<Glance, RingRefused> {
        ask.permitted()?;
        let rings = self.rings.lock();
        let recent = rings.get(&ask.of).ok_or(RingRefused::NoRing)?;
        let newest_first = window.pick(&recent.notes.lock());
        Ok(Glance { opening: recent.ring.opened_by, newest_first, ask })
    }

    /// Oldest first. Check the audience again on delivery, even after a long queue.
    pub fn sample(&self, glance: &mut Glance) -> Result<Option<LumaHeld>, RingRefused> {
        glance.ask.permitted()?;
        let rings = self.rings.lock();
        let recent = rings.get(&glance.ask.of).ok_or(RingRefused::NoRing)?;
        if recent.ring.opened_by != glance.opening {
            return Err(RingRefused::NoRing);
        }
        let reader = recent.ring.reader.clone();
        drop(rings);
        Ok(glance.take(&reader))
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
                let notes: Vec<LumaNote> = recent.notes.lock().iter().filter(|note| from.seq.is_none_or(|seq| note.entry.seq > seq)).copied().collect();
                let noted = recent.named();
                let reader = &recent.ring.reader;
                Passed {
                    of: of.clone(),
                    cursor: Cursor { opening, seq: notes.last().map(|note| note.entry.seq).or(from.seq), noted },
                    binding: reader.binding(),
                    geometry: reader.layout().geometry(),
                    per_second: recent.ring.per_second,
                    missed: noted.saturating_sub(from.noted).saturating_sub(notes.len() as u64),
                    reader: reader.clone(),
                    notes,
                }
            })
            .collect()
    }

    /// The publication's newest entries, newest first, at most `most`, each held where it lies. An entry the
    /// bridge has written over since its note is skipped. Checked now against the call's audience, like a
    /// full frame's planes.
    pub fn newest(&self, ask: &Ask, most: usize) -> Result<Vec<LumaHeld>, RingRefused> {
        self.held(ask, |notes| notes.iter().rev().take(most).copied().collect())
    }

    /// The publication's entries captured after `seq`, oldest first, each held where it lies.
    pub fn since(&self, ask: &Ask, seq: CaptureSeq) -> Result<Vec<LumaHeld>, RingRefused> {
        self.held(ask, |notes| notes.iter().filter(|note| note.entry.seq > seq).copied().collect())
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
    use super::super::rings::OpenedRing;
    use crate::media::frame_block::open_luma;

    /// A ring's mapping held as the core holds one, with no board to claim on.
    const PAGES: continuum_blocks::fixtures::Pages = continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram);
    use super::super::frame_block::Close;
    use continuum_frame::{LumaEntry, LumaGeometry};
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
        let camera = || Publication { activity: uuid::Uuid::from_u128(1), channel: "camera".into() };
        let of = camera();
        rings.open(camera(), OpenedRing { reader, per_second: 5, opened_by: first, clock: () });
        let edge = rings.rings.lock().get(&of).unwrap().edge();
        let mut notes = VecDeque::new();
        for seq in 1..=3u64 {
            let entry = LumaEntry { seq: CaptureSeq(seq), captured_at: CaptureTime(seq * 200_000), full_frame: false };
            let note = writer.push(entry, |luma| luma.fill(seq as u8)).unwrap();
            assert!(rings.note(&of, first, note));
            notes.push_back(note);
        }
        assert_eq!(edge.named(), 3);
        // a note of another binding (an earlier one's, arriving late) indexes nothing and moves no edge, and
        // neither does one from a track that did not open this ring, though its binding is the same
        assert!(!rings.note(&of, first, LumaNote { slot: 2, ..notes[2] }));
        assert!(!rings.note(&of, first, LumaNote { generation: Generation(0), ..notes[2] }));
        assert!(!rings.note(&of, second, notes[2]));
        assert_eq!(edge.named(), 3);

        let all = |notes: &VecDeque<LumaNote>| notes.iter().rev().copied().collect::<Vec<_>>();
        let newest = rings.read(&of, all).unwrap();
        let shown: Vec<(u64, &[u8])> = newest.iter().map(|held| (held.entry().seq.0, held.luma())).collect();
        assert_eq!(shown, [(3, &[3u8; 8][..]), (2, &[2u8; 8][..])]);
        // what this catches: a sample queue pinning the history, cloning the
        // Y bytes for a second viewer, or returning new bytes for a stale note.
        let window = LumaWindow {
            interval: CaptureTime(200_000)..=CaptureTime(600_000),
            spacing: std::time::Duration::from_millis(300),
            most: 2,
        };
        let history = VecDeque::from(notes.clone());
        let picked = window.pick(&history);
        assert_eq!(picked.iter().map(|note| note.entry.seq.0).collect::<Vec<_>>(), [3, 1]);
        let mut glance = Glance {
            ask: Ask { reader: uuid::Uuid::from_u128(2), of: camera() },
            opening: first,
            newest_first: picked,
        };
        let reader = rings.rings.lock().get(&of).expect("open publication").ring.reader.clone();
        let other = glance.take(&reader).expect("capture 1 was overwritten, 3 remains");
        assert_eq!(other.entry().seq.0, 3);
        assert!(std::ptr::eq(other.luma(), newest[0].luma()));
        assert!(glance.take(&reader).is_none());
        drop(other);
        drop(newest);

        // regression for Codex's review at 61abbd9cf5: a waiter on a ring that a rebind replaced is told, and
        // does not wait for a ring that will name nothing more; entries it had not seen are still reported first
        let reopened = open_luma(&PAGES, &AnnouncedLuma { path: dir.path().join("luma"), source, generation, geometry }).unwrap();
        let waiting = tokio::spawn({
            let edge = edge.clone();
            async move { (edge.past(0).await, edge.past(3).await) }
        });
        rings.open(camera(), OpenedRing { reader: reopened, per_second: 5, opened_by: second, clock: () });
        assert_eq!(waiting.await.unwrap(), (Some(3), None));
        for note in notes.iter().skip(1) {
            assert!(rings.note(&of, second, *note));
        }

        // regression for Codex's review of #6560 at cbf20690ab: an old track that closes after its replacement
        // opened must not take the replacement's ring with it. The two rings here are of ONE binding (the same
        // source and generation, as a reconnect can announce), which a close that named the binding could not
        // tell apart; and the late close is answered as stale, never passed over in silence.
        assert_eq!(rings.close(&of, first), Close::Stale);
        assert_eq!(rings.read(&of, all).map(|held| held.len()), Ok(2), "another track's close removes nothing");
        assert_eq!(rings.close(&of, second), Close::Ended);
        assert!(matches!(rings.read(&of, all), Err(RingRefused::NoRing)));
        assert!(!rings.note(&of, second, notes[2]));
        assert_eq!(rings.close(&of, second), Close::Unshown);
    }
}
