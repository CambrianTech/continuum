//! What a prefill chunk costs as a measured curve over its size, not one line (Joel, 2026-12-03: "are the parts too
//! small?"). An engine's time a token depends on how many tokens a step carries, in regimes a line cannot hold: Metal's
//! flash attention reads a mind's whole cache once per query below 20 queries and once per tile above, so at 131k
//! stock llama-bench took 201 ms for 8 tokens and 259 ms for 64 (the M5, 2026-12-03). The lane's recorded steps on the
//! M5 at 150k and deeper: 43.4 ms a token in chunks of 1-7 tokens (16,079 steps), 10.1 in 20-63, 4.9 in 256-1,023. One
//! line through them, fitted mostly on small chunks, priced a 256-token chunk at 131k near 6 s, so the lane never tried
//! one and never learned otherwise.
//!
//! So each power-of-two range of sizes keeps its own line of time a token against depth (the position a chunk's
//! middle lands at), and a token in a larger chunk never costs more than in a smaller one: what one step carries
//! together, it never pays more for (the envelope below). A range with no line of its own is bounded by the smaller
//! ranges' (that envelope), which is what the engine's batching guarantees; it is never a number made up.

use super::measured::{Chunk, Fraction, Measured};

/// The ranges: [1, 2), [2, 4), ... [2^15, 2^16). A chunk past the last counts in it.
pub const RANGES: usize = 16;

/// One range's line of seconds a token against depth, as exponentially weighted sums.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Line {
    weight: f64,
    x: f64,
    y: f64,
    xx: f64,
    xy: f64,
}

/// One chunk as a point of its range's line: the depth its middle landed at, and its seconds a token.
#[derive(Debug, Clone, Copy)]
struct Sample {
    x: f64,
    y: f64,
}

impl Line {
    fn observe(&mut self, keep: f64, Sample { x, y }: Sample) {
        self.weight = keep * self.weight + 1.0;
        self.x = keep * self.x + x;
        self.y = keep * self.y + y;
        self.xx = keep * self.xx + x * x;
        self.xy = keep * self.xy + x * y;
    }

    /// Seconds a token at depth `x`: the line once its samples vary in depth, their mean while they do not (a range
    /// seen at one depth only, priced there); `None` before two samples.
    fn at(&self, x: f64) -> Option<f64> {
        if self.weight <= 1.0 {
            return None;
        }
        let (mx, my) = (self.x / self.weight, self.y / self.weight);
        let cxx = self.xx / self.weight - mx * mx;
        let cxy = self.xy / self.weight - mx * my;
        let slope = if cxx > f64::EPSILON * mx.abs().max(1.0) { (cxy / cxx).max(0.0) } else { 0.0 }; // a deeper token never costs less
        Some((my + slope * (x - mx)).max(0.0))
    }
}

/// A prefill chunk's cost by its size and depth.
#[derive(Debug, Clone, Copy)]
pub struct ChunkCurve {
    smoothing: Fraction,
    lines: [Line; RANGES],
}

fn range(tokens: u64) -> usize {
    (63 - tokens.max(1).leading_zeros() as usize).min(RANGES - 1)
}

impl ChunkCurve {
    pub fn new(smoothing: Fraction) -> Self {
        Self { smoothing, lines: [Line::default(); RANGES] }
    }

    /// Its sums as learned state (640 bytes).
    pub fn save(&self, into: &mut Vec<u8>) {
        for line in &self.lines {
            for value in [line.weight, line.x, line.y, line.xx, line.xy] {
                into.extend_from_slice(&value.to_le_bytes());
            }
        }
    }

    /// What `save` wrote, from the front of `from`; returns the rest. `None` (it unchanged) for bytes it did not write.
    pub fn load<'a>(&mut self, from: &'a [u8]) -> Option<&'a [u8]> {
        let (head, rest) = from.split_at_checked(RANGES * 5 * 8)?;
        let mut lines = [Line::default(); RANGES];
        for (line, bytes) in lines.iter_mut().zip(head.chunks_exact(5 * 8)) {
            let mut values = [0.0; 5];
            for (value, b) in values.iter_mut().zip(bytes.chunks_exact(8)) {
                *value = f64::from_le_bytes(b.try_into().ok()?);
            }
            if !values.iter().all(|value| value.is_finite()) || values[0] < 0.0 {
                return None;
            }
            let [weight, x, y, xx, xy] = values;
            *line = Line { weight, x, y, xx, xy };
        }
        self.lines = lines;
        Some(rest)
    }

    /// One chunk as it ran.
    pub fn observe(&mut self, chunk: Chunk) {
        if chunk.tokens == 0 {
            return;
        }
        let (tokens, x) = (chunk.tokens as f64, chunk.at as f64 + chunk.tokens as f64 / 2.0);
        let y = chunk.took.as_secs_f64() / tokens;
        if !(x.is_finite() && y.is_finite()) {
            return;
        }
        self.lines[range(chunk.tokens)].observe(1.0 - self.smoothing.get(), Sample { x, y });
    }

    /// Seconds `tokens` starting at position `at` take: their range's time a token at the chunk's middle, never more
    /// than a smaller range's there. A range below every measured one is priced at the nearest measured range above
    /// it: a token never costs less in a smaller step, so that is the optimistic bound, and the first such step
    /// measures it. `Unmeasured` while no range has a line.
    pub fn seconds(&self, tokens: u64, at: u64) -> Measured<f64> {
        let x = at as f64 + tokens as f64 / 2.0;
        let r = range(tokens);
        let at_or_below = self.lines[..=r].iter().filter_map(|line| line.at(x)).reduce(f64::min);
        let per_token = at_or_below.or_else(|| self.lines[r + 1..].iter().find_map(|line| line.at(x)));
        match per_token {
            Some(per_token) => Measured::Value(per_token * tokens as f64),
            None => Measured::Unmeasured,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn chunk(tokens: u64, at: u64, ms_a_token: f64) -> Chunk {
        Chunk { tokens, at, took: Duration::from_secs_f64(ms_a_token * tokens as f64 / 1_000.0) }
    }

    // what this catches: a cost model that cannot hold the kernel's regimes (the M5, 2026-12-03: at 150k a 1-7 token
    // chunk 43 ms a token, a 256-token one 4.9), so a replay prices a big chunk 10x too dear.
    #[test]
    fn a_larger_chunk_is_priced_by_its_own_regime() {
        let mut curve = ChunkCurve::new(Fraction::reciprocal(std::num::NonZeroUsize::MIN.saturating_add(63)));
        for at in [100_000u64, 120_000, 150_000, 170_000] {
            let deep = at as f64 / 150_000.0;
            curve.observe(chunk(4, at, 43.0 * deep));
            curve.observe(chunk(16, at, 34.0 * deep));
            curve.observe(chunk(32, at, 10.0 * deep));
            curve.observe(chunk(100, at, 5.7 * deep));
            curve.observe(chunk(300, at, 4.9 * deep));
        }
        let Measured::Value(small) = curve.seconds(16, 150_000) else { panic!("measured") };
        let Measured::Value(large) = curve.seconds(300, 150_000) else { panic!("measured") };
        assert!(large / 300.0 < small / 16.0 / 5.0, "a token in 300 costs under a fifth of one in 16 at depth: {large} vs {small}");
        // an unmeasured range above is bounded by the measured below it, never cheaper than the data says nor unpriced
        assert!(matches!(curve.seconds(2_000, 150_000), Measured::Value(s) if (s / 2_000.0 - 0.0049).abs() < 0.0015));
    }
}
