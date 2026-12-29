//! How one mind hears one voice: which sentence, how far, what of it she missed, and how it ended.
//!
//! A line said aloud is a line of the room first, so whoever is in the room has its words before a sample of it is said. What
//! hearing adds is what the text cannot say, and it is a state, not a message: her attention reads who is speaking now and
//! chooses; nothing here waits, interrupts or repeats a word to her. Only what she was given counts as heard: what the
//! speaker played while she was behind is missed, and said so.
//!
//! PURE: it is told each moment of one [`super::voice_ring::Listen`], in order.

use std::sync::Arc;

use continuum_flow::dataflow::TopicName;
use uuid::Uuid;

use super::openings::ChannelGrant;
use super::rings::Publication;
use super::voice_ring::{Heeded, Listened};

/// What she hears, on her own bus.
pub const HEARING: TopicName = TopicName("mind/hearing");

/// Each voice she has open, as she hears it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hearing(pub Vec<HeardVoice>);

impl Hearing {
    /// The voice she was given by `grant`; none once she closed it, so what an earlier listen to the same voice still had to
    /// say is nothing to a later one (Codex on #6631).
    pub fn voice(&mut self, grant: ChannelGrant) -> Option<&mut HeardVoice> {
        self.0.iter_mut().find(|voice| voice.grant == grant)
    }

    /// Only the voices of `grants` are hers now. True when one was let go.
    pub fn keep(&mut self, grants: &[ChannelGrant]) -> bool {
        let before = self.0.len();
        self.0.retain(|voice| grants.contains(&voice.grant));
        self.0.len() != before
    }

    /// Who she hears speaking now in `activity`: more than one when they speak over each other.
    pub fn speaking(&self, activity: Uuid) -> impl Iterator<Item = &HeardVoice> {
        self.0.iter().filter(move |voice| voice.grant.room() == activity && voice.is_speaking())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Said {
    /// It is being said.
    Now,
    /// To its end.
    Whole,
    /// The voice closed, or went on to another, before its end.
    BrokenOff,
}

/// A sentence as she heard it. In sample frames of its voice: `heard` and `missed` are of the `frames` it has, and what is
/// neither has not been said to her yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardLine {
    pub text: Arc<str>,
    /// The room line it is of; `None` when nobody posted it, and then its words are hers from here.
    pub line: Option<u128>,
    /// `None` while the line is still being made: how long it will be is not known.
    pub frames: Option<u64>,
    pub heard: u64,
    pub missed: u64,
    pub said: Said,
}

/// One voice, as she hears it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeardVoice {
    pub of: Publication,
    pub grant: ChannelGrant,
    /// What it says now, or said last.
    pub line: Option<HeardLine>,
    /// Whether it is open to her still.
    pub open: bool,
    /// Where on the voice's own count its line began.
    from: u64,
}

impl HeardVoice {
    pub fn of(of: &Publication, grant: ChannelGrant) -> Self {
        Self { of: of.clone(), grant, line: None, open: true, from: 0 }
    }

    /// Whether she hears it speaking now.
    pub fn is_speaking(&self) -> bool {
        self.open && self.line.as_ref().is_some_and(|line| line.said == Said::Now)
    }

    pub fn heeds(&mut self, heeded: &Heeded) {
        match heeded {
            Heeded::Span(Listened { unheard, span, words, during }) => {
                if let Some(sentence) = during {
                    if self.line.is_none() || self.from != sentence.from {
                        self.break_off();
                        self.from = sentence.from;
                        let missed = span.span().first - sentence.from; // `during` holds the span's first: said before she had any of it
                        self.line = Some(HeardLine { text: Arc::clone(&sentence.text), line: sentence.line, frames: sentence.frames(), heard: 0, missed, said: Said::Now });
                    } else if let (Some(line), Some(unheard)) = (&mut self.line, unheard) {
                        line.missed += unheard.within(sentence);
                    }
                    if let Some(line) = &mut self.line {
                        line.frames = sentence.frames(); // known once her end is told
                        let hers = u64::from(span.span().frames.get());
                        line.heard += sentence.to.map_or(hers, |to| hers.min(to - span.span().first)); // map_or: still being made, all of the span is of it
                    }
                }
                if let (Some(line), Some(whole)) = (&mut self.line, words.iter().find(|said| said.sentence.from == self.from)) {
                    line.frames = whole.sentence.frames();
                    line.missed = line.missed.max(whole.missed); // its end may be what went by, told only here
                    line.said = Said::Whole;
                }
            }
            Heeded::Closed | Heeded::Refused(_) => {
                self.break_off();
                self.open = false;
            }
        }
    }

    /// What she is told of it speaking now, for her awareness: who, and how far. The words are in the room's line; one that
    /// is no line of the room is quoted once it has been said, and only when she heard all of it: words that went by her are
    /// not hers to have.
    pub fn told(&self) -> Option<String> {
        let line = self.line.as_ref()?;
        let who = &self.of.channel;
        let missed = match (line.missed, line.frames) {
            (0, _) => String::new(),
            (missed, Some(frames)) => format!(", and you missed {} of it", tenths(missed, frames)),
            (_, None) => ", and you missed some of it".to_owned(),
        };
        match (line.said, line.line) {
            (Said::Now, _) if self.open => Some(match line.frames {
                Some(frames) => format!("{who} is speaking aloud now: {} of this line is said{missed}", tenths(line.heard + line.missed, frames)),
                None => format!("{who} is speaking aloud now{missed}"),
            }),
            (Said::Whole, None) if line.missed == 0 && Some(line.heard) == line.frames => Some(format!("{who} said aloud: {:?}", line.text)), // {:?}: one line, its quotes and breaks escaped
            (Said::Whole, None) => Some(format!("{who} said something aloud{missed}")),
            (Said::BrokenOff, _) => Some(match line.frames {
                Some(frames) => format!("{who} broke off after {} of a line{missed}", tenths(line.heard + line.missed, frames)),
                None => format!("{who} broke off in the middle of a line{missed}"),
            }),
            _ => None,
        }
    }

    fn break_off(&mut self) {
        if let Some(line) = self.line.as_mut().filter(|line| line.said == Said::Now) {
            line.said = Said::BrokenOff;
        }
    }
}

/// `part` of `whole` in tenths, the finest she is told it: it moves ten times a line and not fifty times a second.
fn tenths(part: u64, whole: u64) -> String {
    format!("{}%", part.saturating_mul(10).checked_div(whole).map_or(100, |tenths| tenths.min(10) * 10)) // map_or: a line of no length is said
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::frame_block::open_voice;
    use continuum_blocks::{fixtures::Pages, TierKind};
    use continuum_frame::{CaptureTime, Generation, Sentence, SourceId, Unheard, VoiceGeometry};
    use continuum_frame_block::voice::{VoiceRing, VoiceWriter};
    use crate::media::voice_ring::Worded;
    use std::num::{NonZeroU16, NonZeroU32};

    /// A voice of ten sample frames a span, written and held as a listener is given it.
    struct Said10(VoiceWriter, crate::media::frame_block::VoiceReader, HeardVoice);

    impl Said10 {
        fn new(dir: &std::path::Path) -> Self {
            let ten = NonZeroU16::new(10).unwrap();
            let geometry = VoiceGeometry { rate: NonZeroU32::new(1000).unwrap(), channels: NonZeroU16::MIN, span: ten, slots: ten };
            let writer = VoiceWriter::create(VoiceRing { path: dir.join("v"), source: SourceId(1), generation: Generation(1), geometry }).unwrap();
            let reader = open_voice(&Pages(TierKind::Ram), writer.ring()).unwrap();
            let activity = Uuid::new_v4();
            let hears = HeardVoice::of(&Publication { activity, channel: "asha".into() }, ChannelGrant::begins(crate::media::openings::Attendance::native(activity)));
            Self(writer, reader, hears)
        }

        /// The next ten frames are said; she is given them when `hers`, after `unheard`.
        fn span(&mut self, during: &Sentence, hers: bool, unheard: Option<Unheard>) {
            let note = self.0.open(NonZeroU16::new(10).unwrap(), CaptureTime(0)).unwrap().commit();
            if hers {
                let span = self.1.hold(note).unwrap();
                let words = if Some(note.span.end()) == during.to { vec![Worded { sentence: during.clone(), missed: 0 }] } else { Vec::new() };
                self.2.heeds(&Heeded::Span(Listened { unheard, span, words, during: Some(during.clone()) }));
            }
        }

        fn line(&self) -> (u64, u64, Said) {
            let line = self.2.line.as_ref().unwrap();
            (line.heard, line.missed, line.said)
        }
    }

    fn sentence(text: &str, line: Option<u128>, from: u64, to: u64) -> Sentence {
        Sentence { text: text.into(), line, from, to: Some(to) }
    }

    // what this catches: what she missed counted as heard, so she answers words she never had; a line that ended read as
    // still being said, so she waits for ever; one broken off read as finished; and her own room's words said to her twice.
    #[test]
    fn she_knows_how_far_a_voice_is_what_she_missed_and_how_it_ended() {
        let dir = tempfile::tempdir().unwrap();
        let mut asha = Said10::new(dir.path());
        let (up, merge, person) = (sentence("It is up.", Some(1), 0, 30), sentence("Shall I merge?", Some(1), 30, 60), sentence("Wait for me.", None, 60, 70));
        asha.span(&up, false, None); // before she turned to it
        asha.span(&up, true, None);
        assert_eq!(asha.line(), (10, 10, Said::Now));
        assert_eq!(asha.2.told().as_deref(), Some("asha is speaking aloud now: 60% of this line is said, and you missed 30% of it"));
        asha.span(&up, true, None);
        assert_eq!((asha.line(), asha.2.told()), ((20, 10, Said::Whole), None), "the room has the words: said once");
        asha.span(&merge, true, None);
        asha.span(&merge, false, None);
        asha.span(&merge, true, Some(Unheard { expected: 40, next: 50 }));
        assert_eq!(asha.line(), (20, 10, Said::Whole));
        asha.span(&person, true, None);
        assert_eq!(asha.2.told().as_deref(), Some("asha said aloud: \"Wait for me.\""), "nobody posted it: its words are hers from here");
        let aside = sentence("Never mind the deploy.", None, 70, 90);
        asha.span(&aside, false, None);
        asha.span(&aside, true, Some(Unheard { expected: 70, next: 80 }));
        assert_eq!((asha.line(), asha.2.told().as_deref()), ((10, 10, Said::Whole), Some("asha said something aloud, and you missed 50% of it")), "words she did not hear are not quoted to her");
        // the end of one goes by, and the next span she is given is of no sentence: only its end says what she missed
        let cut = sentence("I am leaving now.", None, 90, 110);
        asha.span(&cut, true, None);
        asha.span(&cut, false, None);
        let note = asha.0.open(NonZeroU16::new(10).unwrap(), CaptureTime(0)).unwrap().commit();
        let (span, words) = (asha.1.hold(note).unwrap(), vec![Worded { sentence: cut, missed: 10 }]);
        asha.2.heeds(&Heeded::Span(Listened { unheard: Some(Unheard { expected: 100, next: 110 }), span, words, during: None }));
        assert_eq!((asha.line(), asha.2.told().as_deref()), ((10, 10, Said::Whole), Some("asha said something aloud, and you missed 50% of it")));
        asha.span(&sentence("And then", Some(2), 120, 160), true, None);
        asha.2.heeds(&Heeded::Closed);
        assert_eq!((asha.line(), asha.2.is_speaking()), ((10, 0, Said::BrokenOff), false));
        assert_eq!(asha.2.told().as_deref(), Some("asha broke off after 20% of a line"));
    }

    // what this catches: how far a line is told her as a guess while nobody knows how long it will be, or its length never
    // taken up once it is known.
    #[test]
    fn a_line_still_being_made_is_told_without_how_far_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let mut asha = Said10::new(dir.path());
        let making = Sentence { to: None, ..sentence("It is up, all of it.", Some(1), 0, 0) };
        asha.span(&making, true, None);
        assert_eq!(asha.2.told().as_deref(), Some("asha is speaking aloud now"));
        asha.span(&making, false, None);
        asha.span(&making, true, Some(Unheard { expected: 10, next: 20 }));
        assert_eq!(asha.2.told().as_deref(), Some("asha is speaking aloud now, and you missed some of it"));
        let made = Sentence { to: Some(50), ..making };
        asha.span(&made, true, None);
        assert_eq!((asha.line(), asha.2.told().as_deref()), ((30, 10, Said::Now), Some("asha is speaking aloud now: 80% of this line is said, and you missed 20% of it")));
        asha.span(&made, true, None);
        assert_eq!(asha.line(), (40, 10, Said::Whole));
        let next = Sentence { to: None, ..sentence("And", Some(2), 50, 0) };
        asha.span(&next, false, None);
        asha.span(&next, true, None);
        asha.2.heeds(&Heeded::Closed);
        assert_eq!(asha.2.told().as_deref(), Some("asha broke off in the middle of a line, and you missed some of it"));
    }

    // what this catches: two voices at once heard as one, a voice let go still heard, and a voice of another activity counted.
    #[test]
    fn voices_over_each_other_are_each_heard() {
        let dirs = [(); 2].map(|()| tempfile::tempdir().unwrap());
        let line = sentence("Both.", Some(1), 0, 20);
        let mut hears = Hearing::default();
        let mut room = None;
        for dir in &dirs {
            let mut voice = Said10::new(dir.path());
            voice.2.grant = ChannelGrant::begins(crate::media::openings::Attendance::native(*room.get_or_insert(voice.2.of.activity)));
            voice.span(&line, true, None);
            hears.0.push(voice.2);
        }
        let room = room.unwrap();
        assert_eq!((hears.speaking(room).count(), hears.speaking(Uuid::new_v4()).count()), (2, 0));
        let first = hears.0[0].grant;
        assert!(hears.keep(&[first]) && !hears.keep(&[first]));
        assert_eq!(hears.speaking(room).count(), 1);
        // closed and opened again: the same voice, and what the first listen still says of it, a span or its end, finds nothing
        let of = hears.0[0].of.clone();
        hears.keep(&[]);
        hears.0.push(HeardVoice::of(&of, ChannelGrant::begins(crate::media::openings::Attendance::native(room))));
        assert!(hears.voice(first).is_none());
        assert!(hears.0[0].open && hears.0[0].line.is_none(), "the one she opened now has heard nothing yet");
    }
}
