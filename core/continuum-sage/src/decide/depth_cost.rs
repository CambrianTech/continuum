//! WHAT A READ COSTS BY DEPTH, in bands: the same prefill chunks [`super::measured::ChunkFit`] fits a line
//! through, kept as the median cost of a token in each depth band, with the chunks each band stands on.
//!
//! The line is right where depth costs in proportion (the Intel Mac, Qwen3.5-4B on the CPU, 2026-12-29: 25.2 ms
//! a token plus 9.0e-4 ms per token of depth). It is the wrong shape on a model whose attention reads a bounded
//! top-k: the M5 (Qwen4-35B-A3B, Metal, 474 chunks of 512 to a depth of 334,084, same day) costs 2.49 ms a token
//! under 50k, 3.31 by 100k, then 3.4 to 3.7 out to 334k. A step and a plateau; a line through it understates the
//! cost under 100k and overstates the slope past it.
//!
//! So this answers what was measured and assumes no shape. A band nothing was measured in is absent, nothing
//! measured at all is `None`, and [`DepthCost::read`] refuses a span that leaves the measured bands instead of
//! extending a curve past its evidence. Bands are the powers of two of depth, so their width follows the depth
//! and no width is chosen. Only full chunks are kept (a short one is mostly its fixed cost): the full size is the
//! largest chunk seen, and a larger one restarts the bands, since its cost per token is another quantity.

use std::collections::BTreeMap;
use std::time::Duration;

use super::measured::Chunk;

/// The cost of a token in one depth band.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DepthBand {
    /// The band's depths, `from` inclusive to `to` exclusive.
    pub from: u64,
    pub to: u64,
    /// The full chunks whose middle fell in it.
    pub steps: u64,
    /// The median of those steps' microseconds per token.
    pub median_us_per_token: u64,
}

/// The least-squares line over every kept step: microseconds a token at depth zero, and per token of depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub base_us_per_token: f64,
    pub us_per_token_per_depth: f64,
}

/// What was measured.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthCost {
    /// The full chunk size the measurements are of.
    pub chunk: u64,
    /// The chunks it stands on, over all bands.
    pub steps: u64,
    /// The shallowest and deepest chunk middles measured.
    pub shallowest: u64,
    pub deepest: u64,
    /// The measured bands, shallowest first. A band with no step is absent.
    pub bands: Vec<DepthBand>,
    /// The line over the same steps: `None` until two depths were measured.
    pub fit: Option<Fit>,
}

impl DepthCost {
    /// The time to read the tokens from depth `from` to `to`, summed over the bands the span crosses at
    /// each band's own median. `None` when the span is empty or crosses a band nothing was measured in.
    pub fn read(&self, from: u64, to: u64) -> Option<Duration> {
        if from >= to {
            return None;
        }
        let mut micros = 0u64;
        for index in band_of(from)..=band_of(to - 1) {
            let (low, high) = band_bounds(index);
            let band = self.bands.iter().find(|band| band.from == low)?;
            let tokens = to.min(high) - from.max(low);
            micros = micros.checked_add(tokens.checked_mul(band.median_us_per_token)?)?;
        }
        Some(Duration::from_micros(micros))
    }
}

/// The band a depth falls in: the power of two at or below it (depth 0 reads as 1).
fn band_of(depth: u64) -> u32 {
    depth.max(1).ilog2()
}

/// A band's depths: `[2^index, 2^(index+1))`, the first band taking depth 0 as well.
fn band_bounds(index: u32) -> (u64, u64) {
    let low = if index == 0 { 0 } else { 1u64 << index };
    (low, 1u64 << (index + 1))
}

/// The kept chunks of one Core or one mind.
#[derive(Debug, Clone, Default)]
pub struct DepthBands {
    chunk: u64,
    /// Per band, how many steps cost each whole number of microseconds per token: the median is read
    /// from the counts, exact to a microsecond, and the map is bounded by the costs that occur.
    bands: BTreeMap<u32, BTreeMap<u64, u64>>,
    steps: u64,
    shallowest: u64,
    deepest: u64,
    /// The running sums of the line: depth, cost, depth squared, depth times cost.
    sums: [f64; 4],
}

impl DepthBands {
    /// One prefill chunk as it ran, after no switch. Short chunks are left out.
    pub fn observe(&mut self, chunk: Chunk) {
        let Chunk { tokens, at: from, took } = chunk;
        let Ok(micros) = u64::try_from(took.as_micros()) else { return };
        if tokens == 0 || micros == 0 || tokens < self.chunk {
            return;
        }
        if tokens > self.chunk {
            *self = Self { chunk: tokens, ..Self::default() };
        }
        let depth = from + tokens / 2;
        let cost = micros / tokens;
        *self.bands.entry(band_of(depth)).or_default().entry(cost).or_default() += 1;
        self.shallowest = if self.steps == 0 { depth } else { self.shallowest.min(depth) };
        self.deepest = self.deepest.max(depth);
        self.steps += 1;
        let (x, y) = (depth as f64, cost as f64);
        self.sums = [self.sums[0] + x, self.sums[1] + y, self.sums[2] + x * x, self.sums[3] + x * y];
    }

    /// What it measured: `None` before any full chunk.
    pub fn measured(&self) -> Option<DepthCost> {
        if self.steps == 0 {
            return None;
        }
        let bands = self
            .bands
            .iter()
            .filter_map(|(index, costs)| {
                let (from, to) = band_bounds(*index);
                let steps = costs.values().sum();
                Some(DepthBand { from, to, steps, median_us_per_token: median(costs, steps)? })
            })
            .collect();
        Some(DepthCost { chunk: self.chunk, steps: self.steps, shallowest: self.shallowest, deepest: self.deepest, bands, fit: self.fit() })
    }

    fn fit(&self) -> Option<Fit> {
        let n = self.steps as f64;
        let [x, y, xx, xy] = self.sums;
        let spread = n * xx - x * x;
        if self.shallowest == self.deepest || spread.is_nan() || spread <= 0.0 {
            return None;
        }
        let slope = (n * xy - x * y) / spread;
        Some(Fit { base_us_per_token: (y - slope * x) / n, us_per_token_per_depth: slope })
    }
}

/// The lower median of `steps` costs held as counts.
fn median(costs: &BTreeMap<u64, u64>, steps: u64) -> Option<u64> {
    let mut seen = 0u64;
    costs.iter().find_map(|(cost, count)| {
        seen += count;
        (seen * 2 >= steps).then_some(*cost)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk at `at` whose `(tokens, microseconds)` are `ran`.
    fn step(at: u64, ran: (u64, u64)) -> Chunk {
        Chunk { tokens: ran.0, at, took: Duration::from_micros(ran.1) }
    }

    fn ledger(steps: &[Chunk]) -> DepthBands {
        let mut bands = DepthBands::default();
        for step in steps {
            bands.observe(*step);
        }
        bands
    }

    #[test]
    fn nothing_measured_answers_none() {
        // what this catches: an unmeasured model answering a default pair a caller would size parts from
        assert_eq!(DepthBands::default().measured(), None);
    }

    #[test]
    fn a_step_and_a_plateau_is_answered_as_bands_not_as_a_line() {
        // what this catches: the M5's shape (2.5 ms under 50k, 3.3 ms after) flattened into one slope
        let mut steps = Vec::new();
        for at in (0..40_000).step_by(512) {
            steps.push(step(at, (512, 512 * 2_500)));
        }
        for at in (70_000..120_000).step_by(512) {
            steps.push(step(at, (512, 512 * 3_300)));
        }
        let Some(cost) = ledger(&steps).measured() else { panic!("steps were kept") };
        let at = |depth: u64| cost.bands.iter().find(|band| band.from <= depth && depth < band.to).map(|band| band.median_us_per_token);
        assert_eq!(at(20_000), Some(2_500));
        assert_eq!(at(100_000), Some(3_300));
        assert_eq!(cost.steps, steps.len() as u64);
        assert_eq!(cost.bands.iter().map(|band| band.steps).sum::<u64>(), cost.steps, "every kept step is in exactly one band");
    }

    #[test]
    fn a_line_is_recovered_where_the_cost_is_one() {
        // what this catches: a wrong sum in the fit (the Intel Mac's a = 25.2 ms, b = 9.0e-4 ms per token of depth)
        let steps: Vec<Chunk> = (0..30).map(|i| {
            let from = i * 1_024;
            let depth = (from + 256) as f64;
            step(from, (512, (512.0 * (25_200.0 + 0.9 * depth)) as u64))
        }).collect();
        let Some(DepthCost { fit: Some(fit), .. }) = ledger(&steps).measured() else { panic!("thirty depths give a line") };
        assert!((fit.base_us_per_token - 25_200.0).abs() < 2.0, "base {}", fit.base_us_per_token);
        assert!((fit.us_per_token_per_depth - 0.9).abs() < 0.001, "slope {}", fit.us_per_token_per_depth);
    }

    #[test]
    fn one_depth_gives_bands_and_no_line() {
        // what this catches: a slope divided out of a single depth (a zero spread) reaching a caller as a number
        let Some(cost) = ledger(&[step(1_000, (512, 512 * 3_000)), step(1_000, (512, 512 * 3_100))]).measured() else { panic!("steps were kept") };
        assert_eq!(cost.fit, None);
        assert_eq!(cost.bands.len(), 1);
    }

    #[test]
    fn short_steps_are_left_out_and_a_larger_step_restarts_the_ledger() {
        // what this catches: a prompt's short last chunk (mostly fixed cost) or another chunk size mixed into the medians
        let mut kept = ledger(&[step(0, (512, 512 * 2_000)), step(512, (23, 23 * 9_000))]);
        assert_eq!(kept.measured().map(|cost| (cost.chunk, cost.steps)), Some((512, 1)));
        kept.observe(step(0, (2_048, 2_048 * 1_500)));
        assert_eq!(kept.measured().map(|cost| (cost.chunk, cost.steps)), Some((2_048, 1)));
    }

    #[test]
    fn a_read_is_summed_over_its_own_bands_and_refused_outside_them() {
        // what this catches: a part's cost extended past the depth this node measured, or priced at one band's cost
        let cost = DepthCost {
            chunk: 512,
            steps: 2,
            shallowest: 1_100,
            deepest: 2_100,
            bands: vec![
                DepthBand { from: 1_024, to: 2_048, steps: 1, median_us_per_token: 10 },
                DepthBand { from: 2_048, to: 4_096, steps: 1, median_us_per_token: 30 },
            ],
            fit: None,
        };
        assert_eq!(cost.read(2_000, 2_100), Some(Duration::from_micros(48 * 10 + 52 * 30)));
        assert_eq!(cost.read(1_024, 4_096), Some(Duration::from_micros(1_024 * 10 + 2_048 * 30)));
        assert_eq!(cost.read(4_000, 5_000), None, "past the deepest measured band");
        assert_eq!(cost.read(0, 1_100), None, "before the shallowest measured band");
        assert_eq!(cost.read(2_000, 2_000), None, "an empty span");
    }

    #[test]
    fn the_median_is_the_lower_middle_of_the_counts() {
        // what this catches: a mean standing in for the median (one slow step among fast ones moving the band)
        let Some(cost) = ledger(&[step(0, (512, 512 * 2_000)), step(0, (512, 512 * 2_100)), step(0, (512, 512 * 90_000))]).measured() else { panic!("steps were kept") };
        assert_eq!(cost.bands.first().map(|band| band.median_us_per_token), Some(2_100));
    }
}
