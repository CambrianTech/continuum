//! The voices of the node's activities, and what it is to listen to one.
//!
//! A listener hears each span once, in the order it was said, and is told of every sample frame it did not hear before it
//! hears the next (SAGE-MEDIA.md: "Surface a lost interval before resuming so recognition cannot join unrelated words").
//! It listens at its own pace: behind, it loses spans of its own, and the speaker and the other listeners notice nothing.
//! Whether to open a voice, and what to do when two are heard at once, is the listener's.

use std::sync::{Arc, OnceLock};

use continuum_frame::{CaptureTime, Follows, Generation, Heard, SourceId, Unheard};
use continuum_frame_block::voice::VoiceNote;

use super::frame_block::{VoiceHeld, VoiceReader};
use super::rings::{Ask, Kind, Notes, RingEdge, RingRefused, Rings};

/// The kind of ring a voice is.
pub struct Voice;

impl Kind for Voice {
    type Note = VoiceNote;
    type Reader = VoiceReader;
    type Held = VoiceHeld;

    fn slot(note: &VoiceNote) -> u16 {
        note.slot
    }

    fn of(note: &VoiceNote) -> (SourceId, Generation) {
        (note.source, note.generation)
    }

    fn ring(reader: &VoiceReader) -> ((SourceId, Generation), u16) {
        (reader.binding(), reader.geometry().slots.get())
    }

    fn hold(reader: &VoiceReader, note: VoiceNote) -> Option<VoiceHeld> {
        reader.hold(note)
    }
}

pub type VoiceRings = Rings<Voice>;

/// One span as a listener gets it.
pub struct Listened {
    /// What it did not hear just before this. Nothing may join the two sides of it.
    pub unheard: Option<Unheard>,
    pub span: VoiceHeld,
}

/// One listener's hearing of one opening of a voice. Between spans it holds no slot.
pub struct Listen {
    ask: Ask,
    reader: VoiceReader,
    notes: Notes<Voice>,
    edge: RingEdge,
    since: CaptureTime,
    /// Nothing before the first span it is given.
    heard: Option<Heard>,
    /// Spans that start before this were written over before they could be held.
    gone: u64,
}

impl Listen {
    /// The next span, waiting for it to be said. `None` when the voice has closed and everything it left was heard.
    pub async fn next(&mut self) -> Result<Option<Listened>, RingRefused> {
        loop {
            let named = self.edge.named(); // read before the notes: one that arrives after is waited for below
            let next = {
                let notes = self.notes.lock();
                notes.iter().copied().filter(|note| note.span.captured_at >= self.since && note.span.first >= self.gone).min_by_key(|note| note.span.first)
            };
            // after the wait as well as before it: who has left hears nothing more
            self.ask.permitted()?;
            let Some(note) = next else {
                if self.edge.past(named).await.is_none() {
                    return Ok(None);
                }
                continue;
            };
            self.gone = note.span.end();
            let Some(span) = self.reader.hold(note) else { continue };
            let heard = self.heard.get_or_insert(Heard::from(note.span.first));
            let unheard = match heard.follow(note.span) {
                Follows::On => None,
                Follows::After(unheard) => Some(unheard),
                Follows::Behind => continue,
            };
            return Ok(Some(Listened { unheard, span }));
        }
    }
}

impl Rings<Voice> {
    /// Listen to what `ask` names from `since` on, on its speaker's clock: a mind that turns to a voice already speaking
    /// can hear the sentence from its beginning, as far back as the ring keeps it.
    pub fn listen(&self, ask: Ask, since: CaptureTime) -> Result<Listen, RingRefused> {
        ask.permitted()?;
        let rings = self.rings.lock();
        let recent = rings.get(&ask.of).ok_or(RingRefused::NoRing)?;
        let (reader, notes, edge) = (recent.ring.reader.clone(), Arc::clone(&recent.notes), RingEdge(Arc::clone(&recent.edge)));
        drop(rings);
        Ok(Listen { ask, reader, notes, edge, since, heard: None, gone: 0 })
    }
}

/// The process's one index of voices.
pub fn voices() -> &'static VoiceRings {
    static GLOBAL: OnceLock<VoiceRings> = OnceLock::new();
    GLOBAL.get_or_init(VoiceRings::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::frame_block::{open_voice, Close, Opening};
    use crate::media::perception_registry::audience;
    use crate::media::rings::{OpenedRing, Publication};
    use continuum_blocks::{fixtures::Pages, TierKind};
    use continuum_frame::VoiceGeometry;
    use continuum_frame_block::voice::{VoiceRing, VoiceWriter};
    use std::num::{NonZeroU16, NonZeroU32};
    use uuid::Uuid;

    struct Speaker {
        voice: VoiceWriter,
        of: Publication,
        opening: Opening,
    }

    impl Speaker {
        fn new(dir: &std::path::Path, rings: &VoiceRings, activity: Uuid, name: &str, slots: u16) -> Self {
            let geometry = VoiceGeometry {
                rate: NonZeroU32::new(1000).unwrap(),
                channels: NonZeroU16::MIN,
                span: NonZeroU16::new(10).unwrap(),
                slots: NonZeroU16::new(slots).unwrap(),
            };
            let voice = VoiceWriter::create(VoiceRing { path: dir.join(name), source: SourceId(1), generation: Generation(1), geometry }).unwrap();
            let reader = open_voice(&Pages(TierKind::Ram), voice.ring()).unwrap();
            let (of, opening) = (Publication { activity, channel: name.into() }, reader.opening());
            rings.open(of.clone(), OpenedRing { reader, per_second: 100, opened_by: opening });
            Self { voice, of, opening }
        }

        /// Ten sample frames of `value`, captured at `ms`.
        fn say(&mut self, rings: &VoiceRings, value: i16, ms: u64) {
            let mut open = self.voice.open(NonZeroU16::new(10).unwrap(), CaptureTime(ms * 1000)).unwrap();
            open.samples().fill(value);
            let note = open.commit();
            assert!(rings.note(&self.of, self.opening, note));
        }
    }

    fn said(one: Result<Option<Listened>, RingRefused>) -> (i16, Option<Unheard>) {
        let one = one.unwrap().unwrap();
        (one.span.samples()[0], one.unheard)
    }

    // what this catches: speech joined over a loss, heard twice or out of order; a slow listener costing another one a
    // span; the last words lost because the speaker closed before they were read; and a sentence that can only be heard from
    // where the listener turned to it.
    #[tokio::test]
    async fn each_listener_hears_every_span_in_order_or_is_told_what_it_missed() {
        let (dir, rings) = (tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, quick, slow) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [quick, slow].map(|who| audience::enters(activity, who));
        let mut asha = Speaker::new(dir.path(), &rings, activity, "asha", 3);
        let listen = |reader, since| rings.listen(Ask { reader, of: asha.of.clone() }, CaptureTime(since)).unwrap();
        let (mut quick, mut slow, mut late) = (listen(quick, 0), listen(slow, 0), listen(quick, 20_000));
        asha.say(&rings, 1, 0);
        assert_eq!(said(quick.next().await), (1, None));
        assert_eq!(said(slow.next().await), (1, None));
        for (value, ms) in [(2, 10), (3, 20), (4, 30), (5, 40)] {
            asha.say(&rings, value, ms);
            assert_eq!(said(quick.next().await), (value, None));
        }
        assert_eq!(said(slow.next().await), (3, Some(Unheard { expected: 10, next: 20 })), "2 was written over");
        assert_eq!(rings.close(&asha.of, asha.opening), Close::Ended);
        assert_eq!([said(slow.next().await), said(slow.next().await)], [(4, None), (5, None)], "her last words are still heard");
        assert!(slow.next().await.unwrap().is_none() && quick.next().await.unwrap().is_none());
        assert_eq!(said(late.next().await), (3, None), "from the time it asked for, and that is no loss");
    }

    // what this catches: a voice given to who has left, whether they were waiting for it or behind on it.
    #[tokio::test]
    async fn who_leaves_hears_nothing_said_after_or_kept_from_before() {
        let (dir, rings) = (tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, stays, leaves, never) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [stays, leaves].map(|who| audience::enters(activity, who));
        let mut asha = Speaker::new(dir.path(), &rings, activity, "asha", 3);
        let ask = |reader| Ask { reader, of: asha.of.clone() };
        assert!(matches!(rings.listen(ask(never), CaptureTime(0)), Err(RingRefused::NotInAudience)));
        let (mut stays, mut leaving) = (rings.listen(ask(stays), CaptureTime(0)).unwrap(), rings.listen(ask(leaves), CaptureTime(0)).unwrap());
        let waiting = tokio::spawn(async move { (leaving.next().await.map(|one| one.is_some()), leaving) });
        tokio::task::yield_now().await; // it waits before anything is said
        audience::leaves(activity, leaves);
        asha.say(&rings, 1, 0);
        let (while_waiting, mut leaving) = waiting.await.unwrap();
        assert_eq!(while_waiting, Err(RingRefused::NotInAudience));
        assert!(matches!(leaving.next().await, Err(RingRefused::NotInAudience)));
        assert_eq!(said(stays.next().await), (1, None));
    }
}
