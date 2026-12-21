//! Her ladder: checkpoints below her two newest view ends, kept dense near her end and sparse deep in it, so a prompt
//! that changes anywhere rewinds near the change instead of to zero. A hybrid's recurrent state goes back only to a
//! checkpoint; with only her two newest view ends and two learned prefixes kept, a change older than her last two acts
//! re-prefilled her whole prompt (the M5, 2026-12-03 10:18Z, Aiko: 154,000 tokens, 123,281 matched, 0 reused, 326 s
//! of prefill while her other stream waited 795 s).
//!
//! The ladder holds one rule, no count: a rung goes when the gap its removal leaves is no wider than its upper
//! neighbour's depth below her end. Each rung then covers no more than its own depth, so a change at depth `d` below
//! her end re-prefills at most about `2d` (plus one rung's spacing near the end), and a context of `n` tokens keeps
//! about `log2(n / spacing)` rungs: ~8 at 154k, each ~63 MiB on the M5's Qwen3.6-35B-A3B (30 recurrent layers of a
//! 32x128x128 f32 state and a 3x8192 conv row, its GGUF header). A cooled rung (card ef91d28c) counts as nothing she
//! holds in memory: its bytes lie in her file under the tracked persona-blocks dir, and the stop's publish sweep
//! reclaims files no manifest names (.ckpr is one of ours) — a rung that leaves the ladder goes with the next stop.

use std::time::Duration;

use super::KeptCheckpoint;

/// A rung taken mid-prefill costs at most this share of the prefill it covers: one take per this many take-times of
/// prefill. On the M5 a take measured ~28 ms against ~900 tokens/s of prefill (2026-12-03 12:45Z, Aiko's rewind turn),
/// so a long prefill leaves a rung about every 2.5k tokens and the ladder thins them.
const PREFILL_PER_TAKE: u32 = 100;

/// Her ladder, deepest first, and what her last take cost.
#[derive(Default)]
pub(super) struct Rungs {
    kept: Vec<KeptCheckpoint>,
    took: Option<Duration>,
}

impl Rungs {
    pub(super) fn iter(&self) -> impl Iterator<Item = &KeptCheckpoint> {
        self.kept.iter()
    }

    /// Every rung in place, for the stop path's warm-all to put warmed bytes back into (card ef91d28c).
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = &mut KeptCheckpoint> {
        self.kept.iter_mut()
    }

    /// What she holds below `len` stays; a rung past it described tokens she no longer holds.
    pub(super) fn cut(&mut self, len: usize) {
        self.kept.retain(|kept| kept.end <= len);
    }

    /// A mid-prefill rung is due once this turn has prefilled `since` past its last checkpoint: enough that one take
    /// costs no more than its share. Before her first take is measured, one is due, which measures it; a turn whose
    /// rung was `refused` takes none, so a failing capture is tried once per turn, never at every step.
    pub(super) fn due(&self, since: Duration, refused: bool) -> bool {
        match (refused, self.took) {
            (true, _) => false,
            (false, Some(took)) => since >= took * PREFILL_PER_TAKE,
            (false, None) => true,
        }
    }

    /// What her last take cost, for the next `due`.
    pub(super) fn took(&mut self, took: Duration) {
        self.took = Some(took);
    }

    /// Put `kept` on the ladder in its place (a rung already at its end is replaced), then thin it for her end at
    /// `end`. What thinning drops is freed with it.
    pub(super) fn put(&mut self, kept: KeptCheckpoint, end: usize) {
        let at = self.kept.partition_point(|rung| rung.end < kept.end);
        match self.kept.get_mut(at) {
            Some(rung) if rung.end == kept.end => *rung = kept,
            _ => self.kept.insert(at, kept),
        }
        self.thin(end);
    }

    /// Drop every rung whose gap, once removed, would be no wider than its upper neighbour's depth below `end`; the
    /// newest rung always stays. Position 0 is the floor below the deepest (a restart costs nothing to keep).
    fn thin(&mut self, end: usize) {
        let mut i = 0;
        while i + 1 < self.kept.len() {
            let below = match i.checked_sub(1) {
                Some(under) => self.kept[under].end,
                None => 0,
            };
            let above = self.kept[i + 1].end;
            if above - below <= end.saturating_sub(above) {
                self.kept.remove(i);
                i = i.saturating_sub(1);
            } else {
                i += 1;
            }
        }
    }

    /// The rung ends, deepest first.
    #[cfg(test)]
    pub(super) fn ends(&self) -> Vec<usize> {
        self.kept.iter().map(|rung| rung.end).collect()
    }

    /// Take the rung ending at `end` off the ladder, to rewind to it.
    pub(super) fn take_at(&mut self, end: usize) -> Option<KeptCheckpoint> {
        let at = self.kept.iter().position(|rung| rung.end == end)?;
        Some(self.kept.remove(at))
    }

    /// Put a rung taken by `take_at` back where it was, without thinning (nothing she holds moved).
    pub(super) fn restore(&mut self, kept: KeptCheckpoint) {
        let at = self.kept.partition_point(|rung| rung.end < kept.end);
        self.kept.insert(at, kept);
    }
}
