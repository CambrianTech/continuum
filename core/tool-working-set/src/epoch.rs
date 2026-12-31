//! A mind's history cut into epochs: the spans one head serves.
//!
//! The live core turns her view over when it no longer fits (`delib.view.turnover`), and a
//! relaunch drops the KV regardless. Neither is recorded across her whole history, so the
//! replay models an epoch as a measured wall-clock span: it starts at an act and holds every
//! act within `span_ms` of that start, and the next epoch starts at the next act after it.
//! Idle time therefore creates no empty epochs.

use std::ops::Range;

use crate::history::{EpochMs, Call};

/// The calls one epoch held, as indexes into the mind's calls, oldest first. A mind in several activities has
/// one epoch open in each, so another activity's calls can fall between an epoch's own: her calls stay in the
/// order she made them (her call-to-call chain and her latest acts read that order) and an epoch lists which
/// are its.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Calls {
    /// Every call from its first to its last is its own.
    Span(Range<usize>),
    /// Its own calls, ascending, with others' between.
    Among(Vec<usize>),
}

impl Calls {
    /// `indexes` (ascending) as an epoch's calls: a span when nothing falls between them.
    pub fn of(indexes: impl IntoIterator<Item = usize>) -> Self {
        let indexes: Vec<usize> = indexes.into_iter().collect();
        match (indexes.first(), indexes.last()) {
            (Some(&first), Some(&last)) if last - first + 1 == indexes.len() => Self::Span(first..last + 1),
            _ => Self::Among(indexes),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Span(span) => span.len(),
            Self::Among(indexes) => indexes.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Its first call.
    pub fn first(&self) -> Option<usize> {
        match self {
            Self::Span(span) => (!span.is_empty()).then_some(span.start),
            Self::Among(indexes) => indexes.first().copied(),
        }
    }

    /// From its first call to past its last: its own calls exactly when it is a span.
    pub fn span(&self) -> Range<usize> {
        match self {
            Self::Span(span) => span.start..span.end,
            Self::Among(indexes) => indexes.first().copied().unwrap_or(0)..indexes.last().map_or(0, |last| last + 1), // unwrap_or, map_or: no calls is the empty span
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        let (span, among): (Range<usize>, &[usize]) = match self {
            Self::Span(span) => (span.start..span.end, &[]),
            Self::Among(indexes) => (0..0, indexes),
        };
        span.chain(among.iter().copied())
    }
}

/// One epoch: when it turned over and the calls it held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Epoch {
    pub start: EpochMs,
    pub calls: Calls,
}

/// Cut `calls` (oldest first) into epochs of at most `span_ms` each.
pub fn segment(calls: &[Call], span_ms: u64) -> Vec<Epoch> {
    let mut spans: Vec<(EpochMs, Range<usize>)> = Vec::new();
    for (index, call) in calls.iter().enumerate() {
        match spans.last_mut() {
            Some((start, open)) if call.at.since(*start).millis() < span_ms => open.end = index + 1,
            _ => spans.push((call.at, index..index + 1)),
        }
    }
    spans.into_iter().map(|(start, span)| Epoch { start, calls: Calls::Span(span) }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vocab::{ToolSchema, Vocabulary};

    // what this catches: an epoch that starts on a clock grid instead of at her act (idle
    // hours would become empty epochs and dilute every per-epoch number), or a call landing
    // in the wrong epoch at the span boundary.
    // what this catches: an epoch whose calls have another activity's between them read as a span (the other's
    // calls counted as its own), or a contiguous list kept as a list.
    #[test]
    fn an_epochs_calls_are_a_span_only_when_nothing_falls_between_them() {
        assert_eq!(Calls::of(vec![2, 3, 4]), Calls::Span(2..5));
        let among = Calls::of(vec![0, 2]);
        assert_eq!((among.len(), among.first(), among.span(), among.iter().sum::<usize>()), (2, Some(0), 0..3, 2));
        assert!(Calls::of(Vec::new()).is_empty());
    }

    #[test]
    fn epochs_start_at_an_act_and_hold_what_falls_inside_the_span() {
        let vocab = Vocabulary::new(vec![ToolSchema { name: "code/read".into(), description: String::new(), tokens: 1 }]);
        let tool = vocab.expect("one verb").id("code/read").expect("listed");
        let call = |ms: u64| Call { at: EpochMs::from_millis(ms), tool, activity: None, text: String::new() };
        let calls: Vec<Call> = [0, 10, 99, 100, 5_000, 5_050].into_iter().map(call).collect();
        let epochs = segment(&calls, 100);
        assert_eq!(
            epochs,
            vec![
                Epoch { start: EpochMs::from_millis(0), calls: Calls::Span(0..3) },
                Epoch { start: EpochMs::from_millis(100), calls: Calls::Span(3..4) },
                Epoch { start: EpochMs::from_millis(5_000), calls: Calls::Span(4..6) },
            ]
        );
    }
}
