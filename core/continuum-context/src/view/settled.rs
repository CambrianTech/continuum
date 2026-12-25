//! Her settled front: the leading run of her prompt the next start is most likely to render again, so where a
//! checkpoint of her state is worth most. A hybrid mind resumes only from a checkpoint: Sahar on the 5090 (#2507,
//! 2026-12-03) shared 7,420 tokens with her next start and reused none, because no checkpoint stood at or below it.
//!
//! A start lays her sources down in measured order (`Motion::rank`). The next start keeps the prompt up to the first
//! source that renders differently, so a checkpoint after block `b` is worth the characters through `b` times the
//! chance every source through `b` renders again: `chars(b) * product(1 - q)`. Her log keeps everything it holds
//! (it only appends), and it grows at a start whenever anything collapses, so what follows it moves: nothing after
//! it counts. A source never measured predicts nothing, so the front stops before it.

use crate::motion::Motion;

use super::log::LOG;

/// The walk over one start's blocks, in prompt order.
pub(super) struct Front<'a> {
    chars: usize,
    survives: f64,
    source: Option<&'a str>,
    best: (f64, usize),
}

impl<'a> Front<'a> {
    /// Before the first event: her head, which every start of her epoch lays down unchanged.
    pub(super) fn new(head_chars: usize) -> Self {
        Self { chars: head_chars, survives: 1.0, source: None, best: (head_chars as f64, 0) }
    }

    /// `source` laid a block of `chars`, and her epoch now holds `events`.
    pub(super) fn laid(&mut self, source: &'a str, chars: usize, events: usize, motion: &Motion) {
        if self.source != Some(source) {
            if self.source == Some(LOG) {
                self.survives = 0.0;
            }
            if source != LOG {
                self.survives *= match motion.survives(source) {
                    Some(survives) => survives,
                    None => 0.0, // never measured: nothing predicts its next rendering
                };
            }
            self.source = Some(source);
        }
        self.chars += chars;
        let kept = self.chars as f64 * self.survives;
        if kept > self.best.0 {
            self.best = (kept, events);
        }
    }

    /// The events her settled front holds after the head.
    pub(super) fn events(&self) -> usize {
        self.best.1
    }
}
