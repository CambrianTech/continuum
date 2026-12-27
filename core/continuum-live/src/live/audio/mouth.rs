//! A mind's mouth: what she says goes into her voice's ring as it is said, and whoever opened it reads it there
//! (`continuum_frame_block::voice`; card f2252e5e). No bridge, no mixer and nobody else's turn is in it.
//!
//! A sentence is synthesized faster than it is spoken, so the mouth keeps the time: each span is written when its first
//! sample is due, on a schedule counted from the utterance's beginning, never from the last wake. A wake that comes late writes all that is
//! due and the voice does not drift. An utterance waiting when another ends begins at that very sample.
//!
//! [`Mouth`] is the arithmetic, told the time; [`Speaking`] is the component that wakes it.

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_bridge_protocol::{Playout, Utterance};
use continuum_flow::Qos;
use continuum_frame::{CaptureTime, Sentence};
use continuum_frame_block::voice::{Unsaid, VoiceNote, VoiceWriter};
use continuum_sage::component::{Component, Ctx, Key, Wiring};

/// What came of her voice, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    /// A sentence begins: its words, and which samples it will be. Before the first of them.
    Begins(Sentence),
    /// These samples are in the ring.
    Span(VoiceNote),
    /// These are not.
    Lost(Unsaid),
    /// Where she is in what she says: what a call is told of a voice, whoever plays it.
    Playout(Playout),
}

/// Something to say, at the ring's rate and channels.
pub struct Line {
    pub utterance: Utterance,
    /// Its words.
    pub text: Arc<str>,
    /// The room line they are of ([`Sentence::line`]).
    pub line: Option<u128>,
    pub samples: Vec<i16>,
    /// Whether when it is heard is told from here. Not when a call plays the same words and tells it.
    pub tells: bool,
}

struct Saying {
    line: Line,
    /// When its first sample was due.
    began: Instant,
    /// Sample frames of it already due.
    frames: usize,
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

    /// Begin the next line at `at`; `None` when none waits.
    fn begin(&mut self, at: Instant, said: &mut impl FnMut(Said)) -> Option<()> {
        let line = self.waiting.pop_front()?;
        let (from, channels) = (self.voice.next(), usize::from(self.voice.ring().geometry.channels.get()));
        said(Said::Begins(Sentence { text: Arc::clone(&line.text), line: line.line, from, to: from + (line.samples.len() / channels) as u64 }));
        if line.tells {
            said(Said::Playout(Playout::Began { utterance: line.utterance }));
        }
        self.saying = Some(Saying { line, began: at, frames: 0 });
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
            let due = saying.began + Duration::from_secs_f64(saying.frames as f64 / f64::from(shape.rate.get()));
            let channels = usize::from(shape.channels.get());
            let left = &saying.line.samples[saying.line.samples.len().min(saying.frames * channels)..];
            let next = left.len().min(usize::from(shape.span.get()) * channels) / channels;
            let Some(frames) = u16::try_from(next).ok().and_then(NonZeroU16::new) else {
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
            saying.frames += next;
            match self.voice.open(frames, self.clock.stamp(due)) {
                Ok(mut open) => {
                    open.samples().copy_from_slice(&left[..next * channels]);
                    said(Said::Span(open.commit()));
                }
                Err(why) => said(Said::Lost(why)), // every listener is told by the ring's own numbers too
            }
        }
    }
}

pub enum Input {
    Say(Line),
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
        if let Input::Say(line) = input {
            self.mouth.say(line);
        }
        let now = tokio::time::Instant::now().into_std();
        if let Some(due) = self.mouth.speak(now, &mut self.said) {
            ctx.after(Key::ONE, due.saturating_duration_since(now), Input::Due);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{Follows, Generation, Heard, SourceId, VoiceGeometry};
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
        Line { utterance: Utterance(utterance), text: format!("line {utterance}").into(), line: None, samples: (0..frames).collect(), tells: true }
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
        assert_eq!(words, [("line 1", 0, 25), ("line 2", 25, 35), ("line 3", 35, 45)], "each knows its own samples before the first is said");
        let playout: Vec<_> = all.into_iter().filter_map(|one| if let Said::Playout(playout) = one { Some(playout) } else { None }).collect();
        let [one, two, three] = [1, 2, 3].map(Utterance);
        assert_eq!(playout, [Playout::Began { utterance: one }, Playout::Began { utterance: two }, Playout::Quiet { after: two }, Playout::Began { utterance: three }]);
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
