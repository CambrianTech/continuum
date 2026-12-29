//! The voices of the node's activities, and what it is to listen to one.
//!
//! A listener hears each span once, in the order it was said, and is told of every sample frame it did not hear before it
//! hears the next (SAGE-MEDIA.md: "Surface a lost interval before resuming so recognition cannot join unrelated words").
//! It listens at its own pace: behind, it loses spans of its own, and the speaker and the other listeners notice nothing.
//! Whether to open a voice, and what to do when two are heard at once, is the listener's.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};

use continuum_flow::dataflow::Snapshot;
use continuum_flow::Qos;
use continuum_frame::{CaptureTime, ClockMap, Follows, Generation, Heard, Sentence, SourceId, Unheard};
use continuum_frame_block::voice::VoiceNote;
use continuum_sage::component::{Component, Ctx, Wiring};

use parking_lot::Mutex;

use super::frame_block::{Opening, VoiceHeld, VoiceReader};
use super::openings::ChannelKind;
use super::rings::{Ask, Kind, Mark, Notes, Publication, RingEdge, RingRefused, Rings};

/// The kind of ring a voice is.
pub struct Voice;

impl Kind for Voice {
    type Note = VoiceNote;
    type Reader = VoiceReader;
    type Held = VoiceHeld;
    /// Its sentences, oldest first, for as long as a sample of theirs may still be heard.
    type Beside = VecDeque<Sentence>;
    /// Voices are heard together, so when each spoke is known on one clock.
    type Clock = ClockMap;
    const CHANNEL: ChannelKind = ChannelKind::Voice;

    fn captured(note: &VoiceNote) -> CaptureTime {
        note.span.captured_at
    }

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
    /// The sentences whose last sample this span has: said now, whole, and never before.
    pub words: Vec<Worded>,
    /// The sentence this span is of, begun and perhaps not over.
    pub during: Option<Sentence>,
}

/// A sentence as one listener came by it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Worded {
    pub sentence: Sentence,
    /// How many of its sample frames this listener did not hear: said before it turned to the voice, or lost.
    pub missed: u64,
}

/// Where a listener begins, on its speaker's clock.
#[derive(Clone, Copy, Debug)]
pub enum Begin {
    /// With what was said at that moment.
    At(CaptureTime),
    /// With what was said after it: the newest there was when she opened the voice is not hers (`Opened::after`). `None` when
    /// nothing had been said yet, and then all of it is.
    After(Option<CaptureTime>),
}

impl Begin {
    fn takes(self, said: CaptureTime) -> bool {
        match self {
            Self::At(moment) => said >= moment,
            Self::After(newest) => newest.is_none_or(|newest| said > newest),
        }
    }
}

/// One listener's hearing of one opening of a voice. Between spans it holds no slot.
pub struct Listen {
    ask: Ask,
    reader: VoiceReader,
    notes: Notes<Voice>,
    words: Arc<Mutex<VecDeque<Sentence>>>,
    edge: RingEdge,
    from: Begin,
    /// Nothing before the first span it is given.
    heard: Option<Heard>,
    /// Spans that start before this were given, or were written over before they could be held.
    gone: u64,
    /// What it did not hear of sentences not over yet, and how far it has been given words.
    lost: Vec<Unheard>,
    worded: u64,
}

impl Listen {
    /// The next span that has been said, if one has. Who is no longer in the voice's activity is given nothing more.
    pub fn next(&mut self) -> Result<Option<Listened>, RingRefused> {
        loop {
            self.ask.permitted()?;
            let next = {
                let notes = self.notes.lock();
                notes.iter().copied().filter(|note| self.from.takes(note.span.captured_at) && note.span.first >= self.gone).min_by_key(|note| note.span.first)
            };
            let Some(note) = next else { return Ok(None) };
            self.gone = note.span.end();
            let Some(span) = self.reader.hold(note) else { continue };
            if self.heard.is_none() {
                self.lost.push(Unheard { expected: 0, next: note.span.first }); // what was said before it listened
            }
            let heard = self.heard.get_or_insert(Heard::from(note.span.first));
            let unheard = match heard.follow(note.span) {
                Follows::On => None,
                Follows::After(unheard) => Some(unheard),
                Follows::Behind => continue,
            };
            self.lost.extend(unheard);
            let during = self.words.lock().iter().find(|sentence| sentence.holds(note.span.first)).cloned();
            return Ok(Some(Listened { unheard, span, words: self.words_through(note.span.end()), during }));
        }
    }

    /// The sentences that ended at or before sample frame `end` and after the last one given, with what of each was not
    /// heard. One of which nothing was heard is not given: what was lost says so.
    fn words_through(&mut self, end: u64) -> Vec<Worded> {
        let over: Vec<Sentence> = self.words.lock().iter().filter(|sentence| sentence.is_over_by(end) && !sentence.is_over_by(self.worded)).cloned().collect();
        self.worded = end;
        let lost = &self.lost;
        let missed = |sentence: &Sentence| lost.iter().map(|lost| lost.within(sentence)).sum::<u64>();
        let words = over.into_iter().map(|sentence| Worded { missed: missed(&sentence), sentence }).filter(|said| said.sentence.frames().is_some_and(|frames| said.missed < frames)).collect();
        let open = self.words.lock().iter().find(|sentence| !sentence.is_over_by(end)).map_or(end, |sentence| sentence.from); // map_or: none has begun, so no loss up to here is of one to come
        self.lost.retain(|lost| lost.next > open);
        words
    }
}

/// What a listener comes to know, in order.
pub enum Heeded {
    Span(Listened),
    /// The voice closed, and everything it left was heard.
    Closed,
    /// It is given nothing more.
    Refused(RingRefused),
}

/// A mind listening to one voice, as a part of its own: opening a voice starts it and closing it drops it. It is woken by the
/// voice's mark, once however much was said meanwhile, and rests between.
pub struct Listening<F> {
    pub listen: Listen,
    /// Told of each moment on this part's own worker. A span is held for as long as it is kept.
    pub heeded: F,
}

pub struct Moved(Mark);

impl From<Snapshot<Mark>> for Moved {
    fn from(mark: Snapshot<Mark>) -> Self {
        Self(*mark.value)
    }
}

impl<F: FnMut(Heeded) + Send + 'static> Component for Listening<F> {
    type Input = Moved;
    const NAME: &'static str = "live.listening";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch_reader(self.listen.edge.reader());
    }

    async fn handle(&mut self, Moved(mark): Moved, _: &mut Ctx<Self>) {
        loop {
            match self.listen.next() {
                Ok(Some(span)) => (self.heeded)(Heeded::Span(span)),
                Ok(None) if mark.open => return,
                Ok(None) => return (self.heeded)(Heeded::Closed),
                Err(why) => return (self.heeded)(Heeded::Refused(why)),
            }
        }
    }
}

impl Rings<Voice> {
    /// Listen to what `ask` names from `since` on, on its speaker's clock: a mind that turns to a voice already speaking
    /// can hear the sentence from its beginning, as far back as the ring keeps it.
    pub fn listen(&self, ask: Ask, since: CaptureTime) -> Result<Listen, RingRefused> {
        self.listening(ask, Begin::At(since), None)
    }

    /// `reader` listens to the voice she `opened`, to what is said in it since then. Refused when that voice was replaced
    /// meanwhile: what is offered now says so, and she is given the new one.
    pub fn listen_to(&self, reader: uuid::Uuid, opened: &super::openings::Opened) -> Result<Listen, RingRefused> {
        self.listening(Ask { reader, of: opened.of.clone() }, Begin::After(opened.after), Some(opened.opening))
    }

    fn listening(&self, ask: Ask, from: Begin, opening: Option<Opening>) -> Result<Listen, RingRefused> {
        ask.permitted()?;
        let rings = self.rings.lock();
        let recent = rings.get(&ask.of).filter(|recent| opening.is_none_or(|opening| recent.ring.opened_by == opening)).ok_or(RingRefused::NoRing)?;
        let (reader, notes, words, edge) = (recent.ring.reader.clone(), Arc::clone(&recent.notes), Arc::clone(&recent.beside), recent.edge());
        drop(rings);
        Ok(Listen { ask, reader, notes, words, edge, from, heard: None, gone: 0, lost: Vec::new(), worded: 0 })
    }

    /// The speaker of `opening` begins `sentence`: told before its first span, so it is there when its last is heard. False
    /// when the publication's ring is not of that opening.
    pub fn begins(&self, of: &Publication, opening: Opening, sentence: Sentence) -> bool {
        let rings = self.rings.lock();
        let Some(recent) = rings.get(of).filter(|recent| recent.ring.opened_by == opening) else { return false };
        let oldest = recent.notes.lock().front().map(|note| note.span.first);
        let mut words = recent.beside.lock();
        if let Some(oldest) = oldest {
            words.retain(|said| !said.is_over_by(oldest)); // no span of it is left for a listener behind
        }
        words.push_back(sentence);
        true
    }

    /// The sentence that began at `from`, still being made then, ends at `to`: told before its last span, so it is known
    /// to be over when that is heard. False when that opening is saying no such sentence.
    pub fn ends(&self, of: &Publication, opening: Opening, from: u64, to: u64) -> bool {
        let rings = self.rings.lock();
        let Some(recent) = rings.get(of).filter(|recent| recent.ring.opened_by == opening) else { return false };
        let mut words = recent.beside.lock();
        let making = words.iter_mut().find(|said| said.from == from && said.to.is_none());
        making.map(|sentence| sentence.to = Some(to)).is_some()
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
        fn new(dir: &std::path::Path, rings: &VoiceRings, of: Publication, slots: u16) -> Self {
            let geometry = VoiceGeometry {
                rate: NonZeroU32::new(1000).unwrap(),
                channels: NonZeroU16::MIN,
                span: NonZeroU16::new(10).unwrap(),
                slots: NonZeroU16::new(slots).unwrap(),
            };
            let voice = VoiceWriter::create(VoiceRing { path: dir.join(&*of.channel), source: SourceId(1), generation: Generation(1), geometry }).unwrap();
            let reader = open_voice(&Pages(TierKind::Ram), voice.ring()).unwrap();
            let opening = reader.opening();
            let speaker = Self { voice, of, opening };
            rings.open(speaker.of(), OpenedRing { reader, per_second: 100, opened_by: opening, clock: crate::media::clock::own_clock(std::time::Instant::now()) });
            speaker
        }

        fn of(&self) -> Publication {
            self.of.clone()
        }

        /// Ten sample frames of `value`, captured at `ms`.
        fn say(&mut self, rings: &VoiceRings, value: i16, ms: u64) {
            let mut open = self.voice.open(NonZeroU16::new(10).unwrap(), CaptureTime(ms * 1000)).unwrap();
            open.samples().fill(value);
            let note = open.commit();
            assert!(rings.note(&self.of(), self.opening, note));
        }
    }

    fn said(one: Result<Option<Listened>, RingRefused>) -> (i16, Option<Unheard>) {
        let one = one.unwrap().unwrap();
        (one.span.samples()[0], one.unheard)
    }

    // what this catches: speech joined over a loss, heard twice or out of order; a slow listener costing another one a
    // span; the last words lost because the speaker closed before they were read; and a sentence that can only be heard from
    // where the listener turned to it.
    #[test]
    fn each_listener_hears_every_span_in_order_or_is_told_what_it_missed() {
        let (dir, rings) = (tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, quick, slow) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [quick, slow].map(|who| audience::enters(activity, who));
        let mut asha = Speaker::new(dir.path(), &rings, Publication { activity, channel: "asha".into() }, 3);
        let listen = |speaker: &Speaker, reader, since| rings.listen(Ask { reader, of: speaker.of() }, CaptureTime(since)).unwrap();
        let (mut quick, mut slow, mut late) = (listen(&asha, quick, 0), listen(&asha, slow, 0), listen(&asha, quick, 20_000));
        assert!(quick.next().unwrap().is_none(), "nothing said yet");
        asha.say(&rings, 1, 0);
        assert_eq!([said(quick.next()), said(slow.next())], [(1, None); 2]);
        for (value, ms) in [(2, 10), (3, 20), (4, 30), (5, 40)] {
            asha.say(&rings, value, ms);
            assert_eq!(said(quick.next()), (value, None));
        }
        assert_eq!(said(slow.next()), (3, Some(Unheard { expected: 10, next: 20 })), "2 was written over");
        assert_eq!(rings.close(&asha.of(), asha.opening), Close::Ended);
        assert_eq!([said(slow.next()), said(slow.next())], [(4, None), (5, None)], "her last words are still heard");
        assert!(slow.next().unwrap().is_none() && quick.next().unwrap().is_none());
        assert_eq!(said(late.next()), (3, None), "from the time it asked for, and that is no loss");
    }

    // what this catches: words given before they are said (a mind answering a sentence nobody has heard the end of), given
    // twice, or given as whole to a listener who missed part; and a sentence nobody could still hear kept for ever.
    #[test]
    fn a_sentence_is_given_when_its_last_sample_is_heard_with_what_was_missed_of_it() {
        let (dir, rings) = (tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, quick, slow) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [quick, slow].map(|who| audience::enters(activity, who));
        let mut asha = Speaker::new(dir.path(), &rings, Publication { activity, channel: "asha".into() }, 2);
        let listen = |speaker: &Speaker, reader| rings.listen(Ask { reader, of: speaker.of() }, CaptureTime(0)).unwrap();
        let (mut quick, mut slow) = (listen(&asha, quick), listen(&asha, slow));
        let sentence = |text: &str, from, to| Sentence { text: text.into(), line: None, from, to: Some(to) };
        let words = |heard: Result<Option<Listened>, RingRefused>| heard.unwrap().unwrap().words.into_iter().map(|said| (said.sentence.text.to_string(), said.missed)).collect::<Vec<_>>();
        let (first, second) = (sentence("It is up.", 0, 30), sentence("Shall I merge?", 30, 50));
        assert!(rings.begins(&asha.of(), asha.opening, first));
        asha.say(&rings, 1, 0);
        assert!(words(quick.next()).is_empty() && words(slow.next()).is_empty(), "begun, and not said yet");
        asha.say(&rings, 2, 10);
        assert!(words(quick.next()).is_empty());
        asha.say(&rings, 3, 20);
        assert_eq!(words(quick.next()), [("It is up.".to_owned(), 0)]);
        assert!(rings.begins(&asha.of(), asha.opening, second));
        asha.say(&rings, 4, 30);
        assert!(words(quick.next()).is_empty());
        assert_eq!(words(slow.next()), [("It is up.".to_owned(), 10)], "its second ten were written over");
        asha.say(&rings, 5, 40);
        assert_eq!(words(quick.next()), [("Shall I merge?".to_owned(), 0)]);
        let of = asha.of();
        assert!(rings.begins(&of, asha.opening, sentence("Then I will.", 50, 60)));
        assert_eq!(rings.rings.lock().get(&of).unwrap().beside.lock().len(), 2, "the first can be heard by nobody now");
    }

    // what this catches: a sentence heard while it is being made given as over before it is, so she is answered in the
    // middle of it; its words never given once its end is known; and an end that finds another sentence.
    #[test]
    fn a_sentence_still_being_made_is_over_only_once_its_end_is_told() {
        let (dir, rings) = (tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, benchy) = (Uuid::new_v4(), Uuid::new_v4());
        audience::enters(activity, benchy);
        let mut asha = Speaker::new(dir.path(), &rings, Publication { activity, channel: "asha".into() }, 4);
        let of = asha.of();
        let mut hears = rings.listen(Ask { reader: benchy, of: asha.of() }, CaptureTime(0)).unwrap();
        assert!(rings.begins(&of, asha.opening, Sentence { text: "It is up.".into(), line: None, from: 0, to: None }));
        for ms in [0, 10] {
            asha.say(&rings, 1, ms);
            let one = hears.next().unwrap().unwrap();
            assert!(one.words.is_empty() && one.during.is_some_and(|sentence| sentence.frames().is_none()), "it goes on, and nobody knows how long");
        }
        assert!(!rings.ends(&of, asha.opening, 5, 30), "none began there");
        assert!(rings.ends(&of, asha.opening, 0, 30));
        assert!(!rings.ends(&of, asha.opening, 0, 40), "it ended once");
        asha.say(&rings, 1, 20);
        let last = hears.next().unwrap().unwrap();
        assert_eq!(last.words.iter().map(|said| (&*said.sentence.text, said.missed)).collect::<Vec<_>>(), [("It is up.", 0)]);
    }

    // what this catches: a listener that must be asked, that is not told when a voice closes, or that is given anything said
    // after it left (or kept from before it did); and one who was never in the activity let in.
    #[tokio::test]
    async fn a_listening_part_wakes_to_what_is_said_and_who_leaves_hears_nothing_more() {
        let (dir, rings, bus) = (tempfile::tempdir().unwrap(), VoiceRings::default(), continuum_sage::component::Bus::new());
        let (activity, stays, leaves, never) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        [stays, leaves].map(|who| audience::enters(activity, who));
        let mut asha = Speaker::new(dir.path(), &rings, Publication { activity, channel: "asha".into() }, 3);
        let of = asha.of();
        let ask = |reader| Ask { reader, of: Publication { activity, channel: Arc::clone(&of.channel) } };
        assert!(matches!(rings.listen(ask(never), CaptureTime(0)), Err(RingRefused::NotInAudience)));
        let attend = |reader| {
            let (tell, told) = tokio::sync::mpsc::unbounded_channel();
            let heeded = move |one| assert!(tell.send(one).is_ok(), "test: every moment is read");
            let listening = Listening { listen: rings.listen(ask(reader), CaptureTime(0)).unwrap(), heeded };
            (continuum_sage::component::start(listening, &bus, continuum_flow::dataflow::OwnerId(reader), 0), told)
        };
        let ((_stays, mut stayed), (_leaves, mut left)) = (attend(stays), attend(leaves));
        asha.say(&rings, 1, 0);
        for told in [&mut stayed, &mut left] {
            assert!(matches!(told.recv().await, Some(Heeded::Span(one)) if one.span.samples()[0] == 1));
        }
        audience::leaves(activity, leaves);
        asha.say(&rings, 2, 10);
        assert!(matches!(left.recv().await, Some(Heeded::Refused(RingRefused::NotInAudience))));
        assert!(matches!(stayed.recv().await, Some(Heeded::Span(one)) if one.span.samples()[0] == 2 && one.unheard.is_none()));
        assert_eq!(rings.close(&asha.of(), asha.opening), Close::Ended);
        assert!(matches!(stayed.recv().await, Some(Heeded::Closed)));
    }

    // what this catches (Codex on #6631): the last thing said before she opened a voice, given to her as the first she hears
    // and quoted as heard whole, because its moment is the newest there was; the first moment of a clock, 0, read as none; and
    // a listen granted for one voice given the one that replaced it under the same name.
    #[test]
    fn a_voice_she_opened_begins_after_what_was_said_before() {
        use crate::media::openings::{Openings, Wanted, Wants};
        let (dir, again, rings) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), VoiceRings::default());
        let (activity, benchy) = (Uuid::new_v4(), Uuid::new_v4());
        audience::enters(activity, benchy);
        let of = || Publication { activity, channel: "asha".into() };
        let mut asha = Speaker::new(dir.path(), &rings, of(), 4);
        let opens = || -> Openings {
            let mut wants = Wants::of_mind("me".into());
            wants.members(&[activity]);
            wants.open(activity, Wanted::Every(ChannelKind::Voice)).unwrap();
            wants.of(crate::media::openings::Attendance::room_only, &rings.channels())
        };
        let before = opens();
        asha.say(&rings, 1, 0);
        let mut from_the_start = rings.listen_to(benchy, &before.0[0]).unwrap();
        assert_eq!(said(from_the_start.next()), (1, None), "opened before a word: all of it is hers");
        let opened = opens();
        assert_eq!(opened.0[0].after, Some(CaptureTime(0)));
        let mut hears = rings.listen_to(benchy, &opened.0[0]).unwrap();
        assert!(hears.next().unwrap().is_none(), "said before she opened it");
        asha.say(&rings, 2, 10);
        assert_eq!(said(hears.next()).0, 2, "and the first after it is");
        let _replaced = Speaker::new(again.path(), &rings, of(), 4);
        assert!(matches!(rings.listen_to(benchy, &opened.0[0]), Err(RingRefused::NoRing)), "another voice under that name is not the one she opened");
    }
}
