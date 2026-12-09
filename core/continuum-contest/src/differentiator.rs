//! The differentiator: two contestants' evidence in, which is better out, or not yet (SELECTION.md, "The differentiator:
//! selection is a sort"). A contest is a sort whose comparator is evidence; a differentiator is that comparator, and it
//! may answer that it does not know yet, and what it needs to.
//!
//! [`Sequential`] is the first: measurements in their declared priority (bounds first), each difference judged against
//! its own measured spread, only at looks fixed in advance, each look spending a fixed share of the false-promotion
//! budget, so looking after every outcome never promotes by chance (Codex, 2026-11-28: "repeated 2-SE peeks are not a
//! calibrated verdict").

use super::measure::{Measure, Measures, Observed};

/// What a comparison of `a` with `b` found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Comparison {
    /// `b` is better than `a`.
    Better,
    /// `b` is worse than `a`.
    Worse,
    /// No difference that matters, at the last look.
    Alike,
    /// Not yet, and what it needs.
    Undecided(Needs),
}

/// What a comparison needs before it can say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Needs {
    /// A contestant has no observations at all: insufficient evidence, never a verdict (Codex).
    Observations { of: Side },
    /// Each contestant needs this many observations, the next look.
    Look { observations: u64 },
}

/// Which of the two compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    A,
    B,
}

/// Compares two contestants' outcomes, each in the order their trials were assigned.
pub trait Differentiator<O: Measures<N>, const N: usize> {
    fn compare(&self, a: &[Observed<N>], b: &[Observed<N>]) -> Comparison;
}

/// Ordered measurements, each against its spread, at looks fixed in advance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sequential {
    /// The chance, over every look and measurement, of calling a difference that is not there: its false-promotion
    /// budget, declared by the contest (the A/A gate measures that it is kept).
    alpha: f64,
    /// The first look's observations each; look `k` is at `warmup * 2^k`.
    warmup: u64,
    /// The last look's observations each: no difference there is `Alike`.
    window: u64,
}

/// A sequential rule it cannot calibrate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unsupported {
    /// A first look under two observations each has no spread to judge against: one unequal pair would always be a
    /// verdict (Codex on 7ef45870c9).
    Warmup { asked: u64 },
    /// A budget outside (0, 1).
    Alpha { asked: f64 },
    /// A window before the first look.
    Window { warmup: u64, window: u64 },
}

impl Sequential {
    /// The least first look: two observations each, the fewest a spread is estimated from.
    pub const LEAST_WARMUP: u64 = 2;

    /// A `const fn`, so a use case declares its rule as a constant and an unsupported one fails at compile time.
    pub const fn new(alpha: f64, warmup: u64, window: u64) -> Result<Self, Unsupported> {
        if warmup < Self::LEAST_WARMUP {
            return Err(Unsupported::Warmup { asked: warmup });
        }
        if !(alpha > 0.0 && alpha < 1.0) {
            return Err(Unsupported::Alpha { asked: alpha });
        }
        if window < warmup {
            return Err(Unsupported::Window { warmup, window });
        }
        Ok(Self {
            alpha,
            warmup,
            window,
        })
    }

    /// The looks, in order: `warmup`, doubling, up to and including the first at or past `window`. A caller whose
    /// settled outcomes jump past several looks at once evaluates each it crossed.
    pub fn looks(&self) -> impl Iterator<Item = u64> + '_ {
        std::iter::successors(Some(self.warmup), move |look| {
            (*look < self.window).then(|| look.saturating_mul(2))
        })
    }

    /// The last look `held` observations each reach: its index and size.
    fn reached(&self, held: u64) -> Option<(u32, u64)> {
        self.looks()
            .take_while(|look| *look <= held)
            .enumerate()
            .last()
            .map(|(k, look)| (k as u32, look))
    }
}

/// A running mean and spread over the oriented values of one measurement (Welford).
#[derive(Debug, Clone, Copy, Default)]
struct Running {
    n: u64,
    mean: f64,
    squares: f64,
}

impl Running {
    fn add(&mut self, sample: f64) {
        self.n += 1;
        let delta = sample - self.mean;
        self.mean += delta / self.n as f64;
        self.squares += delta * (sample - self.mean);
    }

    fn variance_of_mean(&self) -> f64 {
        match self.n {
            0 | 1 => 0.0,
            n => self.squares / (n - 1) as f64 / n as f64,
        }
    }
}

/// How often an arm's outcomes were measured: one for each measured, zero for each left unmeasured. Compared first, as a
/// bound kept or broken, so missingness is never imputed nor dropped: an arm that leaves more unmeasured loses on that.
fn measured_rate<const N: usize>(outcomes: &[Observed<N>]) -> Running {
    let mut running = Running::default();
    for outcome in outcomes {
        running.add(f64::from(u8::from(matches!(
            outcome,
            Observed::Measured(_)
        ))));
    }
    running
}

/// One declared measurement over the outcomes that were measured.
fn summary<const N: usize>(
    declared: &[Measure; N],
    outcomes: &[Observed<N>],
    measure: usize,
) -> Running {
    let mut running = Running::default();
    for outcome in outcomes {
        if let Observed::Measured(values) = outcome {
            running.add(declared[measure].oriented(values[measure]));
        }
    }
    running
}

/// Whether `theirs` differs from `ours` beyond the threshold: `Some(true)` when theirs is better.
fn differs(ours: &Running, theirs: &Running, threshold: Option<f64>) -> Option<bool> {
    let difference = theirs.mean - ours.mean;
    if difference == 0.0 || ours.n == 0 || theirs.n == 0 {
        return None;
    }
    let error = (ours.variance_of_mean() + theirs.variance_of_mean()).sqrt();
    let significant = match threshold {
        Some(threshold) => error == 0.0 || difference.abs() / error > threshold,
        None => false, // a budget too small to represent at this look: nothing here can be significant
    };
    significant.then_some(difference > 0.0)
}

impl<O: Measures<N>, const N: usize> Differentiator<O, N> for Sequential {
    fn compare(&self, a: &[Observed<N>], b: &[Observed<N>]) -> Comparison {
        if a.is_empty() {
            return Comparison::Undecided(Needs::Observations { of: Side::A });
        }
        if b.is_empty() {
            return Comparison::Undecided(Needs::Observations { of: Side::B });
        }
        let held = a.len().min(b.len()) as u64;
        let Some((k, look)) = self.reached(held) else {
            return Comparison::Undecided(Needs::Look {
                observations: self.warmup,
            });
        };
        // exactly the first `look` of each, so a comparison asked again before the next look is the same comparison
        let first = look as usize;
        let (Some(a), Some(b)) = (a.get(..first), b.get(..first)) else {
            return Comparison::Undecided(Needs::Look { observations: look });
        };
        // look k spends alpha / 2^(k+1) (so every look together spends alpha), split evenly over missingness and the
        // declared measurements
        let spent = self.alpha / 2f64.powi(k as i32 + 1) / (N + 1) as f64;
        let threshold = normal_quantile(1.0 - spent / 2.0);
        let verdict = differs(&measured_rate(a), &measured_rate(b), threshold).or_else(|| {
            (0..N).find_map(|measure| {
                differs(
                    &summary(&O::DECLARED, a, measure),
                    &summary(&O::DECLARED, b, measure),
                    threshold,
                )
            })
        });
        match verdict {
            Some(true) => Comparison::Better,
            Some(false) => Comparison::Worse,
            None if look >= self.window => Comparison::Alike,
            None => {
                let next = self.looks().find(|next| *next > look).unwrap_or(look); // unwrap_or: the window's own look is the last
                Comparison::Undecided(Needs::Look { observations: next })
            }
        }
    }
}

/// The standard normal's quantile at `p`: Acklam's rational approximation, relative error under 1.15e-9, more
/// than a significance threshold needs. `None` outside (0, 1): there is no such quantile.
pub fn normal_quantile(p: f64) -> Option<f64> {
    const A: [f64; 6] = [
        -3.969683028665376e1,
        2.209460984245205e2,
        -2.759285104469687e2,
        1.38357751867269e2,
        -3.066479806614716e1,
        2.506628277459239,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e1,
        1.615858368580409e2,
        -1.556989798598866e2,
        6.680131188771972e1,
        -1.328068155288572e1,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-3,
        -3.223964580411365e-1,
        -2.400758277161838,
        -2.549732539343734,
        4.374664141464968,
        2.938163982698783,
    ];
    const D: [f64; 4] = [
        7.784695709041462e-3,
        3.224671290700398e-1,
        2.445134137142996,
        3.754408661907416,
    ];
    const LOW: f64 = 0.02425;
    if !(p > 0.0 && p < 1.0) {
        return None;
    }
    let tail = |q: f64| {
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };
    if p < LOW {
        Some(tail((-2.0 * p.ln()).sqrt()))
    } else if p > 1.0 - LOW {
        Some(-tail((-2.0 * (1.0 - p).ln()).sqrt()))
    } else {
        let q = p - 0.5;
        let r = q * q;
        Some(
            (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
                / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0),
        )
    }
}
