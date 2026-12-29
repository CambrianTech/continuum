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
//! and no width is chosen.
//!
//! Every prefill chunk is kept, weighed by its tokens: the median is the cost of the median TOKEN read in the
//! band, in the chunk the lane actually read it in, its fixed part included. The lane cuts steps to a time, so
//! chunk sizes vary (the Intel Mac: 337 full steps of 2,048 and 361 other sizes, review of #6736); a rule that
//! kept one size would stop measuring after a lone large step. A short tail still counts, for its few tokens.

use std::collections::BTreeMap;
use std::time::Duration;

use super::measured::Chunk;

/// The cost of a token in the part of one depth band that was read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepthBand {
    /// The depths chunks read in this band, as spans `(from, to)`, `to` exclusive, shallowest first; spans that
    /// touch are one. A depth between two spans was not read: [`DepthCost::read`] prices it at this band's median
    /// all the same, and a caller who needs coverage reads it here.
    pub spans: Vec<(u64, u64)>,
    /// The chunks that read any of it, and the tokens of theirs that lie in it.
    pub steps: u64,
    pub tokens: u64,
    /// The microseconds per token of the median token read in it, low by under a sixteenth (see [`bucket`]).
    pub median_us_per_token: u64,
}

/// The least-squares line over every kept chunk: microseconds a token at depth zero, and per token of depth.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fit {
    pub base_us_per_token: f64,
    pub us_per_token_per_depth: f64,
}

/// What was measured.
#[derive(Debug, Clone, PartialEq)]
pub struct DepthCost {
    /// The chunks it stands on.
    pub steps: u64,
    /// The shallowest depth a kept chunk began at, and the deepest one ended at.
    pub shallowest: u64,
    pub deepest: u64,
    /// The measured bands, shallowest first. A band no chunk read is absent.
    pub bands: Vec<DepthBand>,
    /// The line over the same chunks: `None` until two depths were measured.
    pub fit: Option<Fit>,
}

impl DepthCost {
    /// An estimate of the time to read the tokens from depth `from` to `to`, each at the median of the band it
    /// lies in. Within one band (one doubling of depth) a gap between the shallowest and the deepest token read is
    /// priced at that band's median: the estimate holds across it, and a read resumed past a gap still gets an
    /// answer. It is no guarantee the depths were read; [`DepthBand::spans`] says which were. `None` when the span
    /// is empty, or reaches a band nothing was read in, or runs shallower or deeper than a band was read.
    pub fn read(&self, from: u64, to: u64) -> Option<Duration> {
        if from >= to {
            return None;
        }
        let (mut at, mut micros) = (from, 0u64);
        while at < to {
            let (band, deepest) = self.bands.iter().find_map(|band| {
                let (shallowest, deepest) = (band.spans.first()?.0, band.spans.last()?.1);
                (shallowest <= at && at < deepest).then_some((band, deepest))
            })?;
            let tokens = to.min(deepest) - at;
            micros = micros.checked_add(tokens.checked_mul(band.median_us_per_token)?)?;
            at += tokens;
        }
        Some(Duration::from_micros(micros))
    }

    /// An estimate of the time to read from the start of a context to depth `to`: what a reader that begins cold
    /// asks. The depths shallower than the shallowest one measured are priced at the shallowest band's median. They
    /// are almost never measured: the lane keeps unswitched steps only, and the step at depth 0 of a mind that was
    /// just brought in is a switched one (the M5, 2026-12-29: 9 steps kept, the shallowest at depth 140). On both
    /// nodes measured a token costs no less the deeper it lands, so this prices the shallow ones at most high.
    /// `None` when `to` is 0, when nothing was measured, or when the read past the shallowest measured depth is
    /// refused ([`Self::read`]).
    pub fn read_to(&self, to: u64) -> Option<Duration> {
        let first = self.bands.first()?;
        let shallowest = first.spans.first()?.0;
        let unmeasured = Duration::from_micros(to.min(shallowest).checked_mul(first.median_us_per_token)?);
        match to.checked_sub(shallowest).filter(|past| *past > 0) {
            Some(_) => self.read(shallowest, to)?.checked_add(unmeasured),
            None => (to > 0).then_some(unmeasured),
        }
    }
}

/// The deepest depth a chunk may end at: half the depths a `u64` counts, so no band's bound overflows. No
/// window comes within fifty binary orders of it.
const DEEPEST: u64 = 1 << (u64::BITS - 1);

/// The band a depth under [`DEEPEST`] falls in: the power of two at or below it, depth 0 with depth 1.
fn band_of(depth: u64) -> u32 {
    (depth | 1).ilog2() // the low bit set: depth 0 shares depth 1's band, every other depth keeps its own
}

/// A band's depths: `[2^index, 2^(index+1))`, the first band taking depth 0 as well; for the bands under [`DEEPEST`].
fn band_bounds(index: u32) -> (u64, u64) {
    (if index == 0 { 0 } else { 1u64 << index }, 1u64 << (index + 1))
}

/// The bucket a cost in microseconds per token is counted in: exact under 32, then sixteen to each doubling, so a
/// band holds at most 976 counts however many costs occur and a bucket's floor is under a sixteenth below any
/// cost in it.
fn bucket(cost: u64) -> u16 {
    let doubling = match cost.checked_ilog2() {
        Some(doubling) if doubling >= 5 => doubling,
        Some(_) | None => return cost as u16,
    };
    (32 + (doubling - 5) * 16 + ((cost >> (doubling - 4)) & 15) as u32) as u16
}

/// The lowest cost counted in `bucket`.
fn floor_of(bucket: u16) -> u64 {
    if bucket < 32 {
        return u64::from(bucket);
    }
    let (doubling, sixteenth) = (5 + u32::from(bucket - 32) / 16, u64::from(bucket - 32) % 16);
    (16 + sixteenth) << (doubling - 4)
}

/// One band's kept chunks.
#[derive(Debug, Clone)]
struct Kept {
    /// The depths chunks read in it: disjoint spans by their start, merged where they touch. One span while a
    /// prompt is read through; more only where reads began apart and have not met.
    spans: BTreeMap<u64, u64>,
    steps: u64,
    tokens: u64,
    /// How many tokens were read at each [`bucket`] of cost.
    costs: BTreeMap<u16, u64>,
}

impl Kept {
    /// Take `read` into the spans, joining every span it overlaps or touches.
    fn cover(&mut self, read: (u64, u64)) {
        let (mut from, mut to) = read;
        while let Some((&start, &end)) = self.spans.range(..=to).next_back() {
            if end < from {
                break;
            }
            self.spans.remove(&start);
            (from, to) = (from.min(start), to.max(end));
        }
        self.spans.insert(from, to);
    }
}

/// The kept chunks of one Core or one mind.
#[derive(Debug, Clone, Default)]
pub struct DepthBands {
    bands: BTreeMap<u32, Kept>,
    steps: u64,
    shallowest: u64,
    deepest: u64,
    /// The running sums of the line, each chunk weighed by its tokens: weight, depth, cost, depth squared, depth times cost.
    sums: [f64; 5],
}

impl DepthBands {
    /// One prefill chunk as it ran, after no switch. One that would end past [`DEEPEST`] is not a chunk.
    pub fn observe(&mut self, chunk: Chunk) {
        let Chunk { tokens, at, took } = chunk;
        let (Ok(micros), Some(end)) = (u64::try_from(took.as_micros()), at.checked_add(tokens)) else { return };
        if tokens == 0 || micros == 0 || end > DEEPEST {
            return;
        }
        let cost = micros / tokens;
        // every band the chunk read any of takes it, over the depths of it the chunk read
        for index in band_of(at)..=band_of(end - 1) {
            let (low, high) = band_bounds(index);
            let read = (at.max(low), end.min(high));
            let kept = self.bands.entry(index).or_insert(Kept { spans: BTreeMap::new(), steps: 0, tokens: 0, costs: BTreeMap::new() });
            kept.cover(read);
            kept.steps += 1;
            kept.tokens += read.1 - read.0;
            *kept.costs.entry(bucket(cost)).or_default() += read.1 - read.0;
        }
        self.shallowest = if self.steps == 0 { at } else { self.shallowest.min(at) };
        self.deepest = self.deepest.max(end);
        self.steps += 1;
        let (w, x, y) = (tokens as f64, (at + tokens / 2) as f64, cost as f64);
        self.sums = [self.sums[0] + w, self.sums[1] + w * x, self.sums[2] + w * y, self.sums[3] + w * x * x, self.sums[4] + w * x * y];
    }

    /// What it measured: `None` before any chunk.
    pub fn measured(&self) -> Option<DepthCost> {
        if self.steps == 0 {
            return None;
        }
        let bands = self
            .bands
            .values()
            .filter_map(|kept| Some(DepthBand { spans: kept.spans.iter().map(|(from, to)| (*from, *to)).collect(), steps: kept.steps, tokens: kept.tokens, median_us_per_token: median(kept)? }))
            .collect();
        Some(DepthCost { steps: self.steps, shallowest: self.shallowest, deepest: self.deepest, bands, fit: self.fit() })
    }

    fn fit(&self) -> Option<Fit> {
        let [n, x, y, xx, xy] = self.sums;
        let spread = n * xx - x * x;
        if self.steps < 2 || spread.is_nan() || spread <= f64::EPSILON * xx {
            return None;
        }
        let slope = (n * xy - x * y) / spread;
        Some(Fit { base_us_per_token: (y - slope * x) / n, us_per_token_per_depth: slope })
    }
}

/// The floor of the bucket holding the lower median of a band's costs.
fn median(kept: &Kept) -> Option<u64> {
    let mut seen = 0u64;
    kept.costs.iter().find_map(|(bucket, count)| {
        seen += count;
        (seen * 2 >= kept.tokens).then_some(floor_of(*bucket))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chunk at `at` whose `(tokens, microseconds)` are `ran`.
    fn step(at: u64, ran: (u64, u64)) -> Chunk {
        Chunk { tokens: ran.0, at, took: Duration::from_micros(ran.1) }
    }

    /// Whether a reported median is `cost`'s bucket floor: at most a sixteenth under it.
    fn near(median: u64, cost: u64) -> bool {
        median <= cost && cost - median <= cost / 16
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
        let at = |depth: u64| cost.bands.iter().find(|band| band.spans.iter().any(|span| span.0 <= depth && depth < span.1)).map(|band| band.median_us_per_token);
        assert!(at(20_000).is_some_and(|cost| near(cost, 2_500)), "{:?}", at(20_000));
        assert!(at(100_000).is_some_and(|cost| near(cost, 3_300)), "{:?}", at(100_000));
        assert_eq!(at(50_000), None, "between the two runs nothing was read");
        assert_eq!(cost.steps, steps.len() as u64);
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
        assert_eq!((cost.shallowest, cost.deepest), (1_000, 1_512));
    }

    #[test]
    fn every_chunk_size_is_kept_and_a_short_tail_weighs_its_few_tokens() {
        // what this catches: Cormac's review of #6736: a largest-chunk rule that stops measuring after one lone
        // large step, and a short dear tail (mostly fixed cost) moving the band as much as a full chunk
        let mut kept = ledger(&[step(4_096, (512, 512 * 2_000)), step(4_608, (23, 23 * 9_000))]);
        kept.observe(step(4_631, (2_048, 2_048 * 2_000)));
        kept.observe(step(6_679, (300, 300 * 2_000)));
        let Some(cost) = kept.measured() else { panic!("chunks were kept") };
        assert_eq!(cost.steps, 4);
        let Some(band) = cost.bands.first() else { panic!("one band was read") };
        assert_eq!((band.spans.as_slice(), band.steps, band.tokens), ([(4_096, 6_979)].as_slice(), 4, 2_883));
        assert!(near(band.median_us_per_token, 2_000), "{band:?}");
    }

    #[test]
    fn contiguous_chunks_from_the_start_price_a_read_from_depth_zero() {
        // what this catches: Cormac's review test of #6736: sixteen contiguous chunks from 0, at 512 and at 2,048,
        // answered None because no chunk's middle fell below half a chunk
        for size in [512u64, 2_048] {
            let chunks: Vec<Chunk> = (0..16).map(|nth| step(nth * size, (size, size * 2_500))).collect();
            let Some(cost) = ledger(&chunks).measured() else { panic!("chunks were kept") };
            let Some(read) = cost.read(0, 16 * size) else { panic!("every depth of it was read, at {size}") };
            assert!(near(read.as_micros() as u64, 16 * size * 2_500), "{read:?} at {size}");
        }
    }

    #[test]
    fn a_read_from_the_start_prices_the_unmeasured_shallow_depths_at_the_shallowest_measured() {
        // what this catches: a cold reader (a dream's part) never priced on a live node, where the step at depth 0 is
        // a switched one and is not kept, so every read from 0 answered None (Cormac's #6739 sized every part Smallest)
        let mut bands = DepthBands::default();
        bands.observe(step(140, (116, 232))); // 2 us a token, depths 140..256
        bands.observe(step(256, (256, 768))); // 3 us a token, depths 256..512
        let Some(cost) = bands.measured() else { panic!("two chunks were kept") };
        assert_eq!(cost.read(0, 512), None, "depth 0 was never read");
        assert_eq!(cost.read_to(512), Some(Duration::from_micros(140 * 2 + 232 + 768)), "the first 140 at the shallowest band's 2 us");
        assert_eq!(cost.read_to(100), Some(Duration::from_micros(200)), "wholly shallower than anything measured");
        assert_eq!(cost.read_to(0), None, "nothing to read");
        assert_eq!(cost.read_to(513), None, "past the deepest measured: still refused");
        assert_eq!(DepthBands::default().measured().and_then(|none| none.read_to(512)), None, "nothing measured");
    }

    #[test]
    fn a_read_is_summed_over_its_own_bands_and_refused_outside_them() {
        // what this catches: a part's cost extended past the depth this node measured, or priced at one band's cost
        let cost = DepthCost {
            steps: 2,
            shallowest: 1_100,
            deepest: 2_100,
            bands: vec![
                DepthBand { spans: vec![(1_024, 2_048)], steps: 1, tokens: 1_024, median_us_per_token: 10 },
                DepthBand { spans: vec![(2_048, 4_096)], steps: 1, tokens: 2_048, median_us_per_token: 30 },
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
        assert!(cost.bands.first().is_some_and(|band| near(band.median_us_per_token, 2_100)), "{:?}", cost.bands.first());
    }

    #[test]
    fn a_read_is_priced_over_the_depths_chunks_read_and_refused_past_them() {
        // what this catches: Codex's review of #6736: chunks at 0, 512 and 1024 placed by their middles (256, 768,
        // 1280) left depth 0 to 255 unmeasured for ever, and priced 1536 to 2048, which no chunk read
        let Some(cost) = ledger(&[step(0, (512, 512 * 20)), step(512, (512, 512 * 20)), step(1_024, (512, 512 * 20))]).measured() else { panic!("steps were kept") };
        assert_eq!(cost.read(0, 1_536), Some(Duration::from_micros(1_536 * 20)));
        assert_eq!(cost.read(1_536, 2_048), None, "past the last chunk's end");
        assert_eq!(cost.read(1_000, 1_537), None, "one token past it");
        assert_eq!((cost.shallowest, cost.deepest), (0, 1_536));
    }

    #[test]
    fn a_gap_inside_a_band_is_priced_as_an_estimate_and_shown_as_unread() {
        // what this catches: Codex's second review of #6736 with Cormac's answer as the caller: chunks at 4096 and
        // 5632 share a band; the result must not say 4608 to 5632 was read, and the estimate must still price it
        let mut kept = ledger(&[step(4_096, (512, 512 * 20)), step(5_632, (512, 512 * 20))]);
        let Some(apart) = kept.measured() else { panic!("chunks were kept") };
        assert_eq!(apart.bands.first().map(|band| band.spans.as_slice()), Some([(4_096, 4_608), (5_632, 6_144)].as_slice()));
        assert_eq!(apart.read(4_096, 4_608), Some(Duration::from_micros(512 * 20)));
        assert_eq!(apart.read(4_608, 5_632), Some(Duration::from_micros(1_024 * 20)), "the gap, at the band's median");
        assert_eq!(apart.read(4_096, 6_144), Some(Duration::from_micros(2_048 * 20)));
        assert_eq!(apart.read(4_096, 6_145), None, "deeper than the band was read");
        assert_eq!(apart.read(4_095, 4_608), None, "shallower than any band was read");
        kept.observe(step(5_120, (512, 512 * 20)));
        kept.observe(step(4_608, (512, 512 * 20)));
        let Some(met) = kept.measured() else { panic!("chunks were kept") };
        assert_eq!(met.bands.first().map(|band| band.spans.as_slice()), Some([(4_096, 6_144)].as_slice()), "reads that meet are one span");
        assert_eq!(met.read(4_096, 6_144), Some(Duration::from_micros(2_048 * 20)));
    }

    #[test]
    fn the_deepest_band_and_a_chunk_past_the_last_depth_do_not_overflow() {
        // what this catches: the last band's upper bound shifted out of a u64, and `at + tokens` wrapping on a public u64
        assert_eq!(ledger(&[step(u64::MAX - 100, (512, 512 * 20))]).measured(), None, "it would wrap");
        assert_eq!(ledger(&[step(DEEPEST - 511, (512, 512 * 20))]).measured(), None, "it would end past the deepest depth");
        let Some(cost) = ledger(&[step(DEEPEST - 512, (512, 512 * 20))]).measured() else { panic!("a chunk ending at the deepest depth is kept") };
        assert_eq!(cost.read(DEEPEST - 512, DEEPEST), Some(Duration::from_micros(512 * 20)));
        assert_eq!(cost.read(DEEPEST - 1, DEEPEST + 1), None);
        assert_eq!(cost.read(u64::MAX - 1, u64::MAX), None);
        assert_eq!(band_bounds(band_of(DEEPEST - 1)), (DEEPEST / 2, DEEPEST));
    }

    #[test]
    fn a_band_holds_a_bounded_number_of_counts_and_a_bucket_is_under_a_sixteenth_wide() {
        // what this catches: one count per distinct microsecond cost (memory growing with the costs that occur), and
        // a bucket wide enough to move a part size
        let mut kept = DepthBands::default();
        for cost in 1..=20_000u64 {
            kept.observe(step(1_024, (512, 512 * cost)));
        }
        assert!(kept.bands.values().all(|band| band.costs.len() <= 976), "{:?}", kept.bands.values().map(|band| band.costs.len()).collect::<Vec<_>>());
        for cost in [1, 31, 32, 33, 1_000, 2_575, 25_200, u64::MAX] {
            assert!(near(floor_of(bucket(cost)), cost), "{cost} counted at {}", floor_of(bucket(cost)));
        }
    }
}
