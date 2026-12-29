//! A mind's mouth: what she says goes into her voice's ring as it is said, and whoever opened it reads it there
//! (`continuum_frame_block::voice`; card f2252e5e). No bridge, no mixer and nobody else's turn is in it.
//!
//! A sentence is synthesized faster than it is spoken, so the mouth keeps the time: each span is written when its first
//! sample is due, on a schedule counted from the utterance's beginning, never from the last wake. A wake that comes late writes all that is
//! due and the voice does not drift. An utterance waiting when another ends begins at that very sample.
//!
//! A line may be given while it is still being made ([`Piece`]): she says what there is of it, waits when there is no more
//! yet, and goes on from the moment the next of it comes. What was late moves the rest of the line, and is never skipped.
//!
//! [`Mouth`] is the arithmetic, told the time; [`Speaking`] is the component that wakes it.

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_bridge_protocol::{Playout, Utterance};
use continuum_flow::Qos;
use continuum_frame::{CaptureTime, Sentence, VoiceGeometry};
use continuum_frame_block::voice::{Unsaid, VoiceNote, VoiceWriter};
use continuum_sage::component::{Component, Ctx, Key, Wiring};

/// What came of her voice, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// A sentence begins: its words, and which samples it will be. Before the first of them.
    Begins(Sentence),
    /// The sentence that began at `from` before all of it was made ends at `to`. Before its last span.
    Ends { from: u64, to: u64 },
    /// These samples are in the ring.
    Span(VoiceNote),
    /// These are not.
    Lost(Unsaid),
    /// Where she is in what she says: what a call is told of a voice, whoever plays it.
    Playout(Playout),
}

/// What is still to be made of a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rest {
    /// It comes, as [`Piece`]s.
    Comes,
    /// Nothing: its end is known.
    Nothing,
}

/// Something to say, at the ring's rate and channels.
pub struct Line {
    pub utterance: Utterance,
    /// Its words.
    pub text: Arc<str>,
    /// The room line they are of ([`Sentence::line`]).
    pub line: Option<u128>,
    pub samples: Vec<i16>,
    pub rest: Rest,
    /// Whether when it is heard is told from here. Not when a call plays the same words and tells it.
    pub tells: bool,
}

/// More of a line she was given before all of it was made.
pub struct Piece {
    pub utterance: Utterance,
    pub samples: Vec<i16>,
    /// What is to come after it. The last may hold no samples.
    pub rest: Rest,
}

struct Saying {
    line: Line,
    /// Its first sample frame in her voice.
    from: u64,
    /// When its first sample was due.
    began: Instant,
    /// Sample frames of it already due.
    frames: usize,
}

impl Saying {
    /// When the next of it is due.
    fn due(&self, shape: VoiceGeometry) -> Instant {
        self.began + Duration::from_secs_f64(self.frames as f64 / f64::from(shape.rate.get()))
    }

    /// Where it ends in her voice, once all of it is made.
    fn ends(&self, shape: VoiceGeometry) -> Option<u64> {
        (self.line.rest == Rest::Nothing).then(|| self.from + (self.line.samples.len() / usize::from(shape.channels.get())) as u64)
    }

    /// The sample frames of its next span. `None` when it is over, or when the next is not made yet: with more to come,
    /// the last span there is waits until something follows it, so its end is always told before its last span is heard.
    fn next(&self, shape: VoiceGeometry) -> Option<NonZeroU16> {
        let left = (self.line.samples.len() / usize::from(shape.channels.get())).saturating_sub(self.frames);
        match u16::try_from(left) {
            Ok(short) if short <= shape.span.get() => NonZeroU16::new(short).filter(|_| self.line.rest == Rest::Nothing),
            Ok(_) | Err(_) => Some(shape.span), // Err: more than a span can hold
        }
    }
}

/// The moment `at` is `captured` on the clock her spans are stamped with.
#[derive(Debug, Clone, Copy)]
pub struct Anchor {
    pub at: Instant,
    pub captured: CaptureTime,
}

impl Anchor {
    fn stamp(&self, when: Instant) -> CaptureTime {
        CaptureTime(self.captured.0 + when.saturating_duration_since(self.at).as_micros() as u64) // 2^64 us is 584,000 years
    }
}

/// Her voice's ring, and what she is saying into it.
pub struct Mouth {
    voice: VoiceWriter,
    clock: Anchor,
    saying: Option<Saying>,
    waiting: VecDeque<Line>,
}

impl Mouth {
    pub fn new(voice: VoiceWriter, clock: Anchor) -> Self {
        Self { voice, clock, saying: None, waiting: VecDeque::new() }
    }

    /// Say `line` after what she is saying.
    pub fn say(&mut self, line: Line) {
        self.waiting.push_back(line);
    }

    /// More of a line of hers, come at `now`. False when she is not saying it, nor about to.
    pub fn more(&mut self, piece: Piece, now: Instant, said: &mut impl FnMut(Said)) -> bool {
        let Piece { utterance, mut samples, rest } = piece;
        let shape = self.voice.ring().geometry;
        if let Some(saying) = self.saying.as_mut().filter(|saying| saying.line.utterance == utterance && saying.line.rest == Rest::Comes) {
            let due = saying.due(shape);
            if saying.next(shape).is_none() && due < now {
                saying.began += now - due; // she had nothing to say since: the rest is said from now
            }
            saying.line.samples.append(&mut samples);
            saying.line.rest = rest;
            if let Some(to) = saying.ends(shape) {
                said(Said::Ends { from: saying.from, to });
            }
            return true;
        }
        let Some(line) = self.waiting.iter_mut().find(|line| line.utterance == utterance && line.rest == Rest::Comes) else { return false };
        line.samples.append(&mut samples);
        line.rest = rest;
        true
    }

    /// Begin the next line at `at`; `None` when none waits.
    fn begin(&mut self, at: Instant, said: &mut impl FnMut(Said)) -> Option<()> {
        let line = self.waiting.pop_front()?;
        let saying = Saying { line, from: self.voice.next(), began: at, frames: 0 };
        let to = saying.ends(self.voice.ring().geometry);
        said(Said::Begins(Sentence { text: Arc::clone(&saying.line.text), line: saying.line.line, from: saying.from, to }));
        if saying.line.tells {
            said(Said::Playout(Playout::Began { utterance: saying.line.utterance }));
        }
        self.saying = Some(saying);
        Some(())
    }

    /// Write everything due at `now`, telling `said` of each. When more will be due; `None` when she is quiet.
    pub fn speak(&mut self, now: Instant, said: &mut impl FnMut(Said)) -> Option<Instant> {
        loop {
            let Some(saying) = self.saying.as_mut() else {
                self.begin(now, said)?;
                continue;
            };
            let shape = self.voice.ring().geometry;
            let due = saying.due(shape);
            let Some(frames) = saying.next(shape) else {
                if saying.line.rest == Rest::Comes {
                    return None; // the next of it wakes her
                }
                // its last sample is over at `due`: what waits begins there, or she is quiet from there
                if due > now {
                    return Some(due);
                }
                let (after, tells) = (saying.line.utterance, saying.line.tells);
                self.saying = None;
                if self.begin(due, said).is_none() {
                    if tells {
                        said(Said::Playout(Playout::Quiet { after }));
                    }
                    return None;
                }
                continue;
            };
            if due > now {
                return Some(due);
            }
            let (channels, at) = (usize::from(shape.channels.get()), saying.frames);
            saying.frames += usize::from(frames.get());
            let span = &saying.line.samples[at * channels..saying.frames * channels];
            match self.voice.open(frames, self.clock.stamp(due)) {
                Ok(mut open) => {
                    open.samples().copy_from_slice(span);
                    said(Said::Span(open.commit()));
                }
                Err(why) => said(Said::Lost(why)), // every listener is told by the ring's own numbers too
            }
        }
    }
}

pub enum Input {
    Say(Line),
    /// More of a line given before all of it was made.
    More(Piece),
    /// More of what she says is due.
    Due,
}

/// The mouth at work: it wakes when a span is due, and not at all while she is quiet.
pub struct Speaking {
    pub mouth: Mouth,
    /// Told of each moment, in order, on this component's worker.
    pub said: Box<dyn FnMut(Said) + Send>,
}

impl Component for Speaking {
    type Input = Input;
    const NAME: &'static str = "live.mouth";
    const QOS: Qos = Qos::Work;
    fn wire(&self, _: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, input: Input, ctx: &mut Ctx<Self>) {
        let now = tokio::time::Instant::now().into_std();
        match input {
            Input::Say(line) => self.mouth.say(line),
            Input::More(piece) => {
                let taken = self.mouth.more(piece, now, &mut self.said);
                debug_assert!(taken, "its speaker sends more only of a line it has not ended");
            }
            Input::Due => {}
        }
        if let Some(due) = self.mouth.speak(now, &mut self.said) {
            ctx.after(Key::ONE, due.saturating_duration_since(now), Input::Due);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{Follows, Generation, Heard, SourceId};
    use continuum_frame_block::voice::{VoiceReader, VoiceRing};
    use std::num::NonZeroU32;

    /// A voice at 1000 sample frames a second in spans of 10: a frame is a millisecond.
    fn mouth(dir: &std::path::Path, at: Instant) -> (Mouth, VoiceReader) {
        let geometry = VoiceGeometry {
            rate: NonZeroU32::new(1000).unwrap(),
            channels: NonZeroU16::MIN,
            span: NonZeroU16::new(10).unwrap(),
            slots: NonZeroU16::new(8).unwrap(),
        };
        let voice = VoiceWriter::create(VoiceRing { path: dir.join("voice"), source: SourceId(1), generation: Generation(1), geometry }).unwrap();
        let reader = VoiceReader::over(voice.ring().map().unwrap(), voice.ring()).unwrap();
        (Mouth::new(voice, Anchor { at, captured: CaptureTime(5_000_000) }), reader)
    }

    fn line(utterance: u64, frames: i16) -> Line {
        Line { utterance: Utterance(utterance), text: format!("line {utterance}").into(), line: None, samples: (0..frames).collect(), rest: Rest::Nothing, tells: true }
    }

    // what this catches: a voice that drifts because each wake sets the next, one that comes out all at once because it was
    // synthesized at once, a pause put between two sentences that were both ready, and a listener told of silence as of
    // a loss. She says 25 ms then 10 ms; the wakes come late by different amounts.
    #[test]
    fn a_voice_keeps_its_own_time_however_late_it_is_woken() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (mut mouth, reader) = mouth(dir.path(), start);
        mouth.say(line(1, 25));
        mouth.say(line(2, 10));
        let mut all = Vec::new();
        let mut speak = |mouth: &mut Mouth, now: u64| {
            let mut said = Vec::new();
            let next = mouth.speak(at(now), &mut |one| said.push(one)).map(|due| due.duration_since(start).as_millis());
            let spans = said.iter().filter(|one| matches!(one, Said::Span(_))).count();
            all.extend(said);
            (spans, next)
        };
        assert_eq!(speak(&mut mouth, 0), (1, Some(10)), "only what is due, not the whole sentence");
        assert_eq!(speak(&mut mouth, 13), (1, Some(20)));
        assert_eq!(speak(&mut mouth, 27), (2, Some(35)), "late: the rest of one and the first of the next, on their own times");
        assert_eq!(speak(&mut mouth, 40), (0, None));
        mouth.say(line(3, 10));
        assert_eq!(speak(&mut mouth, 100), (1, Some(110)));

        let mut heard = Heard::from(0);
        let mut when = Vec::new();
        let mut samples = Vec::new();
        for one in &all {
            let Said::Span(note) = one else { continue };
            let held = reader.hold(*note).unwrap();
            assert_eq!(heard.follow(held.span()), Follows::On, "a silence is not a loss");
            when.push((held.span().captured_at.0 - 5_000_000) / 1000);
            samples.extend_from_slice(held.samples());
        }
        assert_eq!(when, [0, 10, 20, 25, 100]);
        assert_eq!(samples, (0..25).chain(0..10).chain(0..10).collect::<Vec<i16>>());
        let words: Vec<_> = all.iter().filter_map(|one| if let Said::Begins(sentence) = one { Some((&*sentence.text, sentence.from, sentence.to)) } else { None }).collect();
        assert_eq!(words, [("line 1", 0, Some(25)), ("line 2", 25, Some(35)), ("line 3", 35, Some(45))], "each knows its own samples before the first is said");
        let playout: Vec<_> = all.into_iter().filter_map(|one| if let Said::Playout(playout) = one { Some(playout) } else { None }).collect();
        let [one, two, three] = [1, 2, 3].map(Utterance);
        assert_eq!(playout, [Playout::Began { utterance: one }, Playout::Began { utterance: two }, Playout::Quiet { after: two }, Playout::Began { utterance: three }]);
    }

    // what this catches: a line heard only once all of it is made; its samples skipped, repeated or put on top of each other
    // because the next of them came late; a pause where the next came in time; and its end told after its last sample.
    #[test]
    fn a_line_is_said_as_it_is_made_and_waits_for_what_is_late() {
        let dir = tempfile::tempdir().unwrap();
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let (mut mouth, reader) = mouth(dir.path(), start);
        let mut all = Vec::new();
        let piece = |samples: std::ops::Range<i16>, rest| Piece { utterance: Utterance(1), samples: samples.collect(), rest };
        mouth.say(Line { samples: (0..15).collect(), rest: Rest::Comes, ..line(1, 0) });
        assert_eq!(mouth.speak(at(0), &mut |one| all.push(one)), None, "its first ten are heard at once; five are left, and nobody knows if they are its last");
        assert_eq!(all.iter().filter(|one| matches!(one, Said::Span(_))).count(), 1);
        assert!(mouth.more(piece(15..32, Rest::Comes), at(18), &mut |one| all.push(one)), "eight late");
        assert_eq!(mouth.speak(at(18), &mut |one| all.push(one)), Some(at(28)));
        assert_eq!(mouth.speak(at(28), &mut |one| all.push(one)), None, "two are left, and more is to come");
        assert!(mouth.more(piece(32..35, Rest::Nothing), at(30), &mut |one| all.push(one)), "in time: nothing waits for it");
        assert_eq!(mouth.speak(at(30), &mut |one| all.push(one)), Some(at(38)), "and it is said no sooner than it is due");
        assert_eq!(mouth.speak(at(38), &mut |one| all.push(one)), Some(at(43)));
        assert_eq!(mouth.speak(at(43), &mut |one| all.push(one)), None);
        assert!(!mouth.more(piece(0..5, Rest::Nothing), at(50), &mut |one| all.push(one)), "it is over");

        let (mut heard, mut when, mut samples) = (Heard::from(0), Vec::new(), Vec::new());
        for one in &all {
            let Said::Span(note) = one else { continue };
            let held = reader.hold(*note).unwrap();
            assert_eq!(heard.follow(held.span()), Follows::On);
            when.push((held.span().captured_at.0 - 5_000_000) / 1000);
            samples.extend_from_slice(held.samples());
        }
        assert_eq!((when, samples), (vec![0, 18, 28, 38], (0..35).collect::<Vec<i16>>()));
        let place = |wanted: fn(&Said) -> bool| all.iter().rposition(wanted);
        assert!(matches!(&all[0], Said::Begins(sentence) if sentence.to.is_none()));
        assert!(all.contains(&Said::Ends { from: 0, to: 35 }));
        assert!(place(|one| matches!(one, Said::Ends { .. })) < place(|one| matches!(one, Said::Span(_))), "over is known when its last is heard");
    }

    // what this catches: a mouth that is never woken for the rest of a sentence, or that goes on waking when she is quiet.
    #[tokio::test(start_paused = true)]
    async fn a_mouth_at_work_says_a_whole_line_and_then_rests() {
        let dir = tempfile::tempdir().unwrap();
        let began = tokio::time::Instant::now();
        let (mouth, _reader) = mouth(dir.path(), began.into_std());
        let (tell, mut told) = tokio::sync::mpsc::unbounded_channel();
        let said = move |one| assert!(tell.send((tokio::time::Instant::now(), one)).is_ok(), "the test reads every moment");
        let speaking = continuum_sage::component::start(Speaking { mouth, said: Box::new(said) }, &continuum_sage::component::Bus::new(), continuum_flow::dataflow::OwnerId(uuid::Uuid::nil()), 0);
        assert!(speaking.tell(Input::Say(line(7, 25))).await);
        let mut spans = 0;
        let quiet = loop {
            match told.recv().await.unwrap() {
                (_, Said::Span(_)) => spans += 1,
                (at, Said::Playout(Playout::Quiet { after })) => break (at - began, after),
                _ => {}
            }
        };
        assert_eq!((spans, quiet.1), (3, Utterance(7)));
        assert!(quiet.0 >= Duration::from_millis(25), "not over before it was said: {:?}", quiet.0);
        drop(speaking);
        assert!(told.recv().await.is_none(), "nothing is said after she is quiet");
    }
}
