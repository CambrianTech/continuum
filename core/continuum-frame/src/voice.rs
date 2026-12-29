//! A voice as spans of samples on its speaker's own count (the contract agreed with Codex, 2026-12-26, card 4574798b).
//!
//! An opening of a voice counts its sample frames from zero (a sample frame is one sample of every channel), and a span is named by its
//! first and how many it has. The count moves on before anything can drop a span, so order and loss are read from the numbers: a listener
//! that expected one number and is given a later one knows exactly which it did not hear. What happened when is on the
//! speaker's clock; two voices are compared only through a mapping to one listener's clock, and are not compared without
//! one.

use std::num::{NonZeroU16, NonZeroU32};

use crate::{ArrivalTime, CaptureTime, SlotLayout, SlotsError};

/// The shape of a voice's ring, fixed for an opening: a change of any of it is another opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct VoiceGeometry {
    /// Sample frames a second.
    pub rate: NonZeroU32,
    /// Samples in a sample frame, interleaved.
    pub channels: NonZeroU16,
    /// The most sample frames one span has.
    pub span: NonZeroU16,
    pub slots: NonZeroU16,
}

/// One span: its first sample frame on the opening's count, how many it has, and when the first was captured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Span {
    pub first: u64,
    pub frames: NonZeroU16,
    pub captured_at: CaptureTime,
}

impl Span {
    /// The first sample frame after it.
    pub fn end(&self) -> u64 {
        self.first + u64::from(self.frames.get())
    }

    /// How long it lasts, in microseconds.
    pub fn lasts(&self, rate: NonZeroU32) -> u64 {
        u64::from(self.frames.get()) * 1_000_000 / u64::from(rate.get())
    }
}

/// A stretch of a voice that is one sentence, and its words, said by whoever knows them: a mind of her own voice, a
/// recogniser of a person's. On the same count as the samples, `[from, to)`, so it is known exactly when it has been said
/// and what of it a listener missed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sentence {
    pub text: std::sync::Arc<str>,
    /// The line of the room it is of, by its id: who has that line reads its words there, and is told here only how it was
    /// said. None for speech nobody posted.
    pub line: Option<u128>,
    pub from: u64,
    /// Where it ends. `None` while it is still being made: nobody knows its length yet, and nobody is told a guess of it.
    pub to: Option<u64>,
}

impl Sentence {
    /// Whether sample frame `at` is of it.
    pub fn holds(&self, at: u64) -> bool {
        at >= self.from && self.to.is_none_or(|to| at < to)
    }

    /// Whether all of it is before sample frame `end`.
    pub fn is_over_by(&self, end: u64) -> bool {
        self.to.is_some_and(|to| to <= end)
    }

    /// How long it is, once it is known.
    pub fn frames(&self) -> Option<u64> {
        self.to.map(|to| to - self.from)
    }
}

/// Where everything in a voice ring's block is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VoiceLayout {
    geometry: VoiceGeometry,
    slots: SlotLayout,
}

impl VoiceLayout {
    /// The layout of a ring of `geometry` on a host whose pages are `page` bytes. A sample is an `i16`.
    pub fn new(geometry: VoiceGeometry, page: usize) -> Result<Self, SlotsError> {
        let samples = usize::from(geometry.span.get()).saturating_mul(usize::from(geometry.channels.get()));
        let entry_len = samples.saturating_mul(size_of::<i16>()); // a saturated length is refused as too large
        Ok(Self { geometry, slots: SlotLayout::new(geometry.slots, entry_len, page)? })
    }

    pub fn geometry(&self) -> VoiceGeometry {
        self.geometry
    }

    pub fn slots(&self) -> &SlotLayout {
        &self.slots
    }
}

/// Sample frames of one opening a listener did not hear: from the one it expected to the one before `next`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Unheard {
    pub expected: u64,
    pub next: u64,
}

impl Unheard {
    /// How many sample frames of `sentence` are in it.
    pub fn within(&self, sentence: &Sentence) -> u64 {
        let next = sentence.to.map_or(self.next, |to| self.next.min(to)); // map_or: one still being made goes on past here
        next.saturating_sub(self.expected.max(sentence.from))
    }
}

/// What a span is to a listener that has heard up to some point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Follows {
    /// The very next.
    On,
    /// After a loss: say it, and let nothing join the two sides.
    After(Unheard),
    /// Heard already, or older than what is: not to be heard again.
    Behind,
}

/// How far one listener has heard one opening of a voice. Another opening is another count: it gets its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heard {
    expected: u64,
}

impl Heard {
    /// Listening from sample frame `from` on: what came before it was not asked for, and is no loss.
    pub fn from(from: u64) -> Self {
        Self { expected: from }
    }

    /// `span` is given to the listener.
    pub fn follow(&mut self, span: Span) -> Follows {
        if span.first < self.expected {
            return Follows::Behind;
        }
        let unheard = Unheard { expected: self.expected, next: span.first };
        self.expected = span.end();
        if unheard.expected == unheard.next { Follows::On } else { Follows::After(unheard) }
    }
}

/// A speaker's clock on a listener's: `captured` there was `arrived` here, give or take `uncertain` microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockMap {
    pub captured: CaptureTime,
    pub arrived: ArrivalTime,
    pub uncertain: u64,
}

/// A stretch of the listener's own time, its ends known to `uncertain` microseconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stretch {
    from: i128,
    to: i128,
    uncertain: u64,
}

impl ClockMap {
    /// When `span` was said, in the listener's time.
    pub fn said(&self, span: Span, rate: NonZeroU32) -> Stretch {
        let from = i128::from(self.arrived.0) + i128::from(span.captured_at.0) - i128::from(self.captured.0);
        Stretch { from, to: from + i128::from(span.lasts(rate)), uncertain: self.uncertain }
    }
}

/// Whether two voices were heard at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Together {
    /// For this many microseconds at the least.
    AtLeast(u64),
    No,
    /// The clocks are not known well enough to say.
    Unknown,
}

impl Stretch {
    pub fn with(&self, other: &Stretch) -> Together {
        let shared = self.to.min(other.to) - self.from.max(other.from);
        let uncertain = i128::from(self.uncertain) + i128::from(other.uncertain);
        match (u64::try_from(shared - uncertain), shared + uncertain <= 0) {
            (Ok(sure), _) if sure > 0 => Together::AtLeast(sure),
            (_, true) => Together::No,
            _ => Together::Unknown,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: NonZeroU32 = NonZeroU32::new(16_000).unwrap();

    fn span(first: u64, frames: u16, captured_at: u64) -> Span {
        Span { first, frames: NonZeroU16::new(frames).unwrap(), captured_at: CaptureTime(captured_at) }
    }

    // what this catches: a lost stretch joined over (a recogniser would hear a word nobody said), one named by the wrong
    // numbers, the start of listening called a loss, and a span heard twice.
    #[test]
    fn a_listener_knows_exactly_what_it_did_not_hear() {
        let mut heard = Heard::from(320);
        assert_eq!(heard.follow(span(320, 160, 0)), Follows::On);
        assert_eq!(heard.follow(span(480, 160, 0)), Follows::On);
        assert_eq!(heard.follow(span(800, 160, 0)), Follows::After(Unheard { expected: 640, next: 800 }));
        assert_eq!(heard.follow(span(640, 160, 0)), Follows::Behind);
        assert_eq!(heard.follow(span(960, 160, 0)), Follows::On);
    }

    // what this catches: two voices called together, or apart, by clocks that cannot say. Two speakers with unrelated
    // clocks, each mapped to one listener's: 10 ms spans that share 4 ms are together when the clocks are known to 1 ms
    // each and unknown at 3 ms each; spans 5 ms apart are apart at 1 ms each and unknown at 3 ms.
    #[test]
    fn voices_are_together_only_as_far_as_the_clocks_can_say() {
        let at = |captured: u64, arrived: u64, uncertain: u64| {
            let map = ClockMap { captured: CaptureTime(captured), arrived: ArrivalTime(arrived), uncertain };
            map.said(span(0, 160, captured + 500), RATE)
        };
        let one = |uncertain| at(9_000_000, 50_000, uncertain);
        assert_eq!(one(1_000).with(&at(70, 56_000, 1_000)), Together::AtLeast(2_000));
        assert_eq!(one(3_000).with(&at(70, 56_000, 3_000)), Together::Unknown);
        assert_eq!(one(1_000).with(&at(70, 65_000, 1_000)), Together::No);
        assert_eq!(one(3_000).with(&at(70, 65_000, 3_000)), Together::Unknown);
        assert_eq!(at(70, 65_000, 1_000).with(&one(1_000)), Together::No, "either way round");
    }
}
