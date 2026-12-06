//! A prediction's measured error, and what it fits (Joel, 2026-11-29: "build it more formally ... reuse in other objects
//! and cases"; Codex, 2026-11-29: estimate the reserve from prior completed measurements only).
//!
//! Anything that sizes work from a predicted cost (a lane's prefill chunk, a fit's offer, a switch-in, a turn's bound, a
//! memory need) has two parts: the model that predicts, and the error it is known to make. [`Calibration`] is the
//! second, for any model: it keeps the ratio of what happened to what was predicted over its recent history and answers
//! the [`Margin`] that covers a declared share of it (its coverage). It learns both ways: a model that improves shrinks
//! its margin. It knows nothing about what is predicted.
//!
//! [`Linear`] is the most common model, a fixed part plus a part a unit (a prefill chunk: a pass over the context plus a
//! time a token; a copy: a setup plus a time a byte), over any [`Amount`]. [`Linear::within`] solves
//! `margin x (fixed + units x per_unit) <= room` for the most units, and says when none fit: what to do then is the
//! caller's admission rule, never a default here.
//!
//! The lane's chunk sizing was the first user: on the M5 (2026-11-29, 565 recorded prefill steps) 33.6% of chunks sized
//! to the room with no reserve finished inside it; a p95 calibration over the last 256 steps, warm from 64, covered
//! 93.8% of the held-out steps at 60% of the room (`continuum-capture` `lane_decisions --model`).

use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

use super::measured::{Fraction, Measured, Window};

/// How a calibration is kept: how many recent ratios it holds, how many before its margin is used, and the share of
/// outcomes the margin covers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CalibrationParams {
    pub retains: NonZeroUsize,
    pub warm_from: NonZeroUsize,
    pub coverage: Fraction,
}

/// What a calibration says now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Margin {
    /// No calibration was consulted: size as the model predicts.
    None,
    /// Too few measured outcomes to say: `seen` of the `needs` it uses before it answers. The caller sizes as it would
    /// with no calibration, and says so.
    Cold { seen: u64, needs: u64 },
    /// What happened was at most `ratio` times what was predicted, for `coverage` of the last `samples` outcomes. Below
    /// one when the model over-predicts: the margin then lets more fit.
    Warm { ratio: f64, samples: usize },
}

/// Why an outcome did not teach a calibration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unusable {
    /// Nothing was predicted (zero), or the prediction was not a number: no ratio exists.
    NoPrediction,
    /// The measurement was not a finite, non-negative amount.
    NotMeasured,
}

/// A model's error, as the ratio of what happened to what it predicted, over its recent outcomes.
#[derive(Debug, Clone)]
pub struct Calibration {
    params: CalibrationParams,
    window: Window,
    seen: u64,
}

impl Margin {
    /// The factor a cost is taken at: one when no calibration says otherwise (none consulted, or still cold).
    pub fn factor(self) -> f64 {
        match self {
            Self::Warm { ratio, .. } => ratio,
            Self::None | Self::Cold { .. } => 1.0,
        }
    }
}

impl Calibration {
    pub fn new(params: CalibrationParams) -> Self {
        Self { params, window: Window::new(params.retains), seen: 0 }
    }

    /// One completed outcome: `actual` happened where `predicted` was expected (in one unit, any unit).
    pub fn observe(&mut self, predicted: f64, actual: f64) -> Result<f64, Unusable> {
        if !(predicted.is_finite() && predicted > 0.0) {
            return Err(Unusable::NoPrediction);
        }
        if !(actual.is_finite() && actual >= 0.0) {
            return Err(Unusable::NotMeasured);
        }
        let ratio = actual / predicted;
        self.window.observe(ratio);
        self.seen += 1;
        Ok(ratio)
    }

    /// What it measured, as learned state: how many outcomes it has seen, then its window of ratios.
    pub fn save(&self, into: &mut Vec<u8>) {
        into.extend_from_slice(&self.seen.to_le_bytes());
        self.window.save(into);
    }

    /// What `save` wrote, whole or refused (`false`, it unchanged).
    pub fn load(&mut self, from: &[u8]) -> bool {
        let Some((seen, rest)) = from.split_first_chunk::<8>() else { return false };
        let mut window = self.window.clone(); // cold: once, at start
        match window.load(rest) {
            Some([]) => {
                (self.seen, self.window) = (u64::from_le_bytes(*seen), window);
                true
            }
            Some(_) | None => false,
        }
    }

    /// The margin that covers its declared share of recent outcomes, or why it cannot say yet.
    pub fn margin(&self) -> Margin {
        let needs = self.params.warm_from.get() as u64;
        match (self.seen >= needs, self.window.quantile(self.params.coverage)) {
            (true, Measured::Value(ratio)) => Margin::Warm { ratio, samples: (self.seen as usize).min(self.window.retains()) },
            (true, Measured::Unmeasured) | (false, _) => Margin::Cold { seen: self.seen, needs },
        }
    }

    pub fn params(&self) -> CalibrationParams {
        self.params
    }
}

/// An amount a cost is counted in: time, bytes, anything with a scale.
pub trait Amount: Copy {
    fn amount(self) -> f64;
}

impl Amount for Duration {
    fn amount(self) -> f64 {
        self.as_secs_f64()
    }
}

/// A cost with a fixed part and a part a unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Linear<Q> {
    pub fixed: Q,
    pub per_unit: Q,
}

/// How many units fit a room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fits {
    /// All that was asked for.
    Whole(NonZeroU64),
    /// Fewer than asked: the most that fit.
    Part(NonZeroU64),
    /// Not one unit fits beside the fixed part: the caller's admission rule decides (a minimum quantum, a deferral).
    None,
}

impl<Q: Amount> Linear<Q> {
    /// The most units, up to `most`, whose cost at `margin` stays within `room`: `margin x (fixed + n x per_unit) <=
    /// room`. A free unit (zero per-unit cost) fits whole whenever the fixed part does.
    pub fn within(&self, room: Q, margin: f64, most: NonZeroU64) -> Fits {
        self.rising().within(room, margin, most)
    }

    /// What `units` cost, with no margin: the prediction a calibration is taught against.
    pub fn cost(&self, units: u64) -> f64 {
        self.rising().cost(units)
    }

    /// The same cost with no depth part: one fit for both shapes.
    fn rising(&self) -> Rising<Q> {
        Rising { fixed: self.fixed, per_unit: self.per_unit, depth: 0.0 }
    }
}

/// A cost that rises with how deep a unit sits: `fixed + n x per_unit + depth x n^2 / 2`, `depth` in the amount's unit
/// per unit squared. A prefill chunk is one: each position past the chunk's start attends to every one before it, so a
/// rate learned from shallow chunks sized a deep one several times too long (the M5, 2026-11-28 02:30-02:45Z: a
/// 158,871-token prompt prefilled at 3.62 ms a fresh token against 1.08 under 40k).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rising<Q> {
    pub fixed: Q,
    pub per_unit: Q,
    pub depth: f64,
}

impl<Q: Amount> Rising<Q> {
    /// The most units, up to `most`, whose cost at `margin` stays within `room`:
    /// `margin x (fixed + n x per_unit + depth x n^2 / 2) <= room`. A free unit fits whole whenever the fixed part does.
    pub fn within(&self, room: Q, margin: f64, most: NonZeroU64) -> Fits {
        let budget = room.amount() / margin - self.fixed.amount();
        if !(budget.is_finite() && budget >= 0.0) {
            return Fits::None;
        }
        let (per_unit, depth) = (self.per_unit.amount(), self.depth);
        let units = if depth > 0.0 {
            (((per_unit * per_unit + 2.0 * depth * budget).sqrt() - per_unit) / depth).floor()
        } else if per_unit > 0.0 {
            (budget / per_unit).floor()
        } else {
            most.get() as f64
        };
        match NonZeroU64::new(units.min(most.get() as f64) as u64) {
            Some(n) if n == most => Fits::Whole(n),
            Some(n) => Fits::Part(n),
            None => Fits::None,
        }
    }

    /// What `units` cost, with no margin: the prediction a calibration is taught against.
    pub fn cost(&self, units: u64) -> f64 {
        let n = units as f64;
        self.fixed.amount() + self.per_unit.amount() * n + self.depth * n * n / 2.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(retains: usize, warm_from: usize) -> CalibrationParams {
        let n = |v| NonZeroUsize::new(v).expect("test: not zero"); // expect: literals
        CalibrationParams { retains: n(retains), warm_from: n(warm_from), coverage: Fraction::of(0.95).expect("test: a fraction") } // expect: a literal
    }

    // what this catches: a calibration that answers before it has the outcomes it declared (a p95 from three samples
    // is noise), that cannot follow a model which improves (a margin that only grows), or that learns from an outcome
    // with no prediction behind it.
    #[test]
    fn a_calibration_is_cold_until_warm_then_covers_its_share_and_follows_the_model_both_ways() {
        let mut c = Calibration::new(params(100, 20));
        for _ in 0..19 {
            assert!(c.observe(1.0, 1.5).is_ok());
        }
        assert_eq!(c.margin(), Margin::Cold { seen: 19, needs: 20 });
        for i in 0..81 {
            assert!(c.observe(1.0, if i % 20 == 0 { 3.0 } else { 1.5 }).is_ok());
        }
        assert!(matches!(c.margin(), Margin::Warm { ratio, samples: 100 } if ratio == 1.5), "p95 of mostly 1.5 with 5% outliers at 3: {:?}", c.margin());
        for _ in 0..100 {
            assert!(c.observe(2.0, 1.0).is_ok());
        }
        assert!(matches!(c.margin(), Margin::Warm { ratio, .. } if ratio == 0.5), "a model that now over-predicts lets more fit: {:?}", c.margin());
        assert_eq!(c.observe(0.0, 1.0), Err(Unusable::NoPrediction));
        assert_eq!(c.observe(1.0, f64::NAN), Err(Unusable::NotMeasured));
    }

    // what this catches: a sizing that reserves margin on the per-unit part only (the fixed part overruns by the same
    // error), that rounds a unit over the room, or that invents a unit when none fits.
    #[test]
    fn a_linear_cost_fits_the_most_units_at_a_margin_and_says_when_none_fit() {
        let ms = Duration::from_millis;
        let chunk = Linear { fixed: ms(127), per_unit: Duration::from_micros(437) };
        let most = NonZeroU64::new(4_096).expect("test: not zero"); // expect: a literal
        // today, no margin: (1,000 - 127) / 0.437 = 1,997 tokens (the M5's decision 0/10 moved 1,995)
        assert_eq!(chunk.within(ms(1_000), 1.0, most), Fits::Part(NonZeroU64::new(1_997).expect("test: not zero"))); // expect: a literal
        // at a 1.6 margin: (1,000 / 1.6 - 127) / 0.437 = 1,139 tokens; the margin covers the fixed part too
        let Fits::Part(n) = chunk.within(ms(1_000), 1.6, most) else { panic!("a part fits") };
        assert_eq!(n.get(), 1_139);
        assert!(1.6 * chunk.cost(n.get()) <= 1.0 && 1.6 * chunk.cost(n.get() + 1) > 1.0, "the most that fit, and not one more");
        assert_eq!(chunk.within(ms(5_000), 1.0, most), Fits::Whole(most), "a room past the whole request fits it whole");
        assert_eq!(chunk.within(ms(200), 1.6, most), Fits::None, "the fixed part alone exceeds the room at the margin");
        let free = Linear { fixed: ms(1), per_unit: Duration::ZERO };
        assert_eq!(free.within(ms(10), 1.0, most), Fits::Whole(most));
    }
}
