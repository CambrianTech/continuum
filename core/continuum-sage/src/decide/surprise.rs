//! How much of its past a learner keeps, measured by its own surprise (Joel, 2026-11-28: the ideal "depend[s] on the
//! work itself"). Its memory is the observations since the world last surprised it: a miss larger than the learner
//! expected (its recent misses, plus its ignorance at that input) cuts the span to `ceiling / surprise`, never below
//! `floor`; an expected one grows it by one, never past `ceiling`. A learner keeps `1 - 1/span` of its past at each
//! observation. Every learner that forgets uses this one owner: the ridge (`ridge.rs`) and a mind's context price
//! (`continuum_context::price`, whose fit that never forgot priced Atlas's 207k-token act at 18.7 s against 74-155 s
//! measured, the M5, 2026-12-03).

use std::num::NonZeroUsize;

use super::measured::{Ewma, Fraction, Measured};

#[derive(Debug, Clone, Copy)]
pub struct Surprise<const M: usize> {
    span: f64,
    floor: f64,
    ceiling: f64,
    /// Each target's squared miss over its last `floor` observations or so: what a miss is judged against.
    recent: [Ewma; M],
}

impl<const M: usize> Surprise<M> {
    /// A learner that remembers at least `floor` observations (its parameters' count: fewer cannot determine them)
    /// and at most `ceiling`, starting at the ceiling.
    pub fn new(floor: NonZeroUsize, ceiling: NonZeroUsize) -> Self {
        let ceiling_f = ceiling.get().max(floor.get()) as f64;
        Self { span: ceiling_f, floor: floor.get() as f64, ceiling: ceiling_f, recent: [Ewma::new(Fraction::reciprocal(floor)); M] }
    }

    /// As [`Self::new`], resuming a span and recent misses its owner saved.
    pub fn resume(floor: NonZeroUsize, ceiling: NonZeroUsize, span: f64, recent: [Measured<f64>; M]) -> Self {
        let mut surprise = Self::new(floor, ceiling);
        surprise.restore(span);
        for (ewma, saved) in surprise.recent.iter_mut().zip(recent) {
            if let Measured::Value(square) = saved {
                ewma.observe(square);
            }
        }
        surprise
    }

    /// What one observation keeps of the past, given each target's squared miss and the squared miss its ignorance at
    /// this input explains (in the target's units). A learner whose recent misses are none is maximally surprised by
    /// any miss; one with nothing yet to expect is not surprised.
    ///
    /// `held`: the observations' worth the learner holds now, when it counts them. Its memory is then exactly the
    /// observations since the last surprise: what it keeps never leaves it holding more than its span. Decayed once
    /// per observation alone, a past of 600 acts outweighed a dozen surprising ones for about 60 more acts (a held
    /// share of `2/n` after `n`). In steady state the held worth is the span already, so the cap changes nothing.
    pub fn keep_holding(&mut self, misses: [(f64, f64); M], held: f64) -> f64 {
        let keep = self.keep(misses);
        if held > 0.0 { keep.min((self.span - 1.0) / held) } else { keep }
    }

    /// [`Self::keep_holding`] for a learner that does not count what it holds (the ridge decays toward its prior).
    pub fn keep(&mut self, misses: [(f64, f64); M]) -> f64 {
        let surprise = misses
            .iter()
            .zip(&self.recent)
            .map(|(&(square, ignorance), recent)| match recent.mean().value().map(|recent| recent + ignorance) {
                Some(expected) if expected > 0.0 => square / expected,
                Some(_) if square > 0.0 => self.ceiling,
                Some(_) | None => 1.0,
            })
            .fold(1.0, f64::max);
        self.span = if surprise > 1.0 { self.span.min(self.ceiling / surprise) } else { self.span + 1.0 }.clamp(self.floor, self.ceiling);
        for (recent, &(square, _)) in self.recent.iter_mut().zip(&misses) {
            recent.observe(square);
        }
        1.0 - 1.0 / self.span
    }

    /// The observations it remembers now.
    pub fn span(&self) -> f64 {
        self.span
    }

    /// Each target's recent squared miss, for its owner to save beside the span.
    pub fn recent(&self) -> [Measured<f64>; M] {
        self.recent.map(|recent| recent.mean())
    }

    /// A saved span, held within the floor and ceiling it was built with.
    pub fn restore(&mut self, span: f64) {
        if span.is_finite() {
            self.span = span.clamp(self.floor, self.ceiling);
        }
    }
}
