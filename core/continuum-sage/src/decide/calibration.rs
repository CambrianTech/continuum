//! What a predicted cost fits (Joel, 2026-11-29: "build it more formally ... reuse in other objects and cases").
//!
//! [`Linear`] is the most common model, a fixed part plus a part a unit (a prefill chunk: a pass over the context plus a
//! time a token; a copy: a setup plus a time a byte), over any [`Amount`]. [`Linear::within`] solves
//! `margin x (fixed + units x per_unit) <= room` for the most units, and says when none fit: what to do then is the
//! caller's admission rule, never a default here.
//!
//! A learning job's lesson rows are its user: the most rows whose cost fits the waiters' room.

use std::num::NonZeroU64;
use std::time::Duration;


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
