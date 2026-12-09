//! What an outcome measures (SELECTION.md, "What is measured"). Every measurement is raw, in its own unit, and declared
//! either a bound (kept when at or under its limit, a limit the system already declares) or an objective (a direction
//! and a unit). Nothing combines them into a score: a differentiator compares one contestant with another on the same
//! measurement, in the declared order.

/// Which way an objective is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Higher,
    Lower,
}

/// What one measurement is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Kept when the value is at or under `limit`.
    Bound { limit: f64 },
    /// Better in `direction`.
    Objective { direction: Direction },
}

/// One declared measurement: its name, its unit, and what it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Measure {
    pub name: &'static str,
    pub unit: &'static str,
    pub kind: Kind,
}

impl Measure {
    /// The value a differentiator compares, oriented so higher is better: for a bound, one when it was kept and zero
    /// when broken (so its mean is the rate of keeping it); for an objective, the value, negated when lower is better.
    pub fn oriented(&self, value: f64) -> f64 {
        match self.kind {
            Kind::Bound { limit } => f64::from(u8::from(value <= limit)),
            Kind::Objective {
                direction: Direction::Higher,
            } => value,
            Kind::Objective {
                direction: Direction::Lower,
            } => -value,
        }
    }
}

/// A contest's outcome type: its `N` measurements, declared in priority order (the differentiator compares the first
/// that differs; bounds are declared before objectives), and their values for one outcome.
pub trait Measures<const N: usize>: Copy {
    const DECLARED: [Measure; N];
    fn values(&self) -> [f64; N];
}

/// One outcome as it was observed: its measurements, or a finished trial whose outcome could not be measured (a level
/// whose loss is not known yet). Unmeasured is terminal, never pending, and never imputed: a differentiator compares how
/// often each arm leaves its outcomes unmeasured before it compares any measurement (Codex, 2026-11-29: "never impute
/// zero or silently discard adverse cases").
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Observed<const N: usize> {
    Measured([f64; N]),
    Unmeasured,
}
