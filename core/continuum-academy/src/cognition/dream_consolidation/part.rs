//! How much of a cluster one distillation reads, from what a read costs on this node.
//!
//! A generation was filled to its window: 1,835 episodes in 277,866 tokens for one fact (the M5, 2026-12-29), and all of
//! it read again after a stop. A read's token costs more the deeper it lands, and every part pays its own head and
//! answer, so between one long read and many short ones there is a cheapest, and the node's own measurement
//! ([`DepthCost`]) says where. Every part is a fact kept before the next is read.
//!
//! No part waits for a measurement: on a quiet node nothing else reads, so nothing would ever be measured. The first
//! part is the smallest worth reading, and it measures; while the cheapest size is the deepest one measured, the next
//! part is twice it. Which of these sized a part is said with it ([`By`]).

use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use continuum_base::token_estimate::estimate_prompt_tokens;
use continuum_sage::decide::DepthCost;

use crate::inference::read_cost::ReadCost;

/// How much of a cluster one generation reads.
#[derive(Debug, Clone)]
pub(super) enum Parts {
    /// As much as its window holds: an adapter whose reads this node does not run and cannot measure.
    Window,
    /// The cheapest part by the served engine's own measurement; `None` until it has read something.
    Measured(Option<Arc<ReadCost>>),
}

impl Parts {
    /// For `model` as this node serves it: measured where its own engine runs the reads.
    pub(super) fn served(model: &str) -> Self {
        match crate::inference::in_process_engine::node_engine() {
            Some(_) => Self::Measured(crate::inference::read_cost::measured(model)),
            None => Self::Window,
        }
    }
}

/// What every part pays whatever it reads: the lens and the prior beliefs before the observations, the answer after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PartOverhead {
    pub head_tokens: NonZeroU64,
    pub answer_tokens: u64,
}

/// The observations of a cluster no part has read yet, in both measures: read in tokens, cut in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Unread {
    pub bytes: usize,
    pub tokens: u64,
}

impl Unread {
    pub(super) fn of<'a>(texts: impl Iterator<Item = &'a str>) -> Self {
        texts.fold(Self::default(), |sum, text| Self { bytes: sum.bytes + text.len(), tokens: sum.tokens + u64::from(estimate_prompt_tokens(text)) })
    }

    /// The bytes `tokens` of it hold, at its own rate; `None` where they are all of it, which no byte count cuts (a
    /// listed episode takes its number too, so its own bytes would leave the last one out).
    fn bytes_of(&self, tokens: u64) -> Option<usize> {
        let part = (tokens < self.tokens).then(|| self.bytes as u128 * u128::from(tokens) / u128::from(self.tokens));
        part.map(|bytes| bytes as usize) // under `self.bytes`, a usize
    }
}

/// What sized a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum By {
    /// All its window holds.
    Window,
    /// Nothing measured prices it yet: as many observations as its own head, the smallest worth the head.
    Smallest,
    /// The cheapest is the deepest measured, and deeper may be cheaper still: twice it, which measures it.
    Deeper,
    /// The cheapest of the sizes measured, with a larger one measured and dearer, or the whole cluster.
    Cheapest,
}

/// The next part of a cluster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Part {
    pub bytes: usize,
    pub by: By,
}

/// The next part of what is `unread`, at most `window` bytes. A generation that reads no observations (a review of her
/// beliefs) has its window.
pub(super) fn next_part(parts: &Parts, overhead: PartOverhead, unread: Unread, window: usize) -> Part {
    let whole = Part { bytes: window, by: By::Window };
    let Parts::Measured(cost) = parts else { return whole };
    let Some(total) = NonZeroU64::new(unread.tokens) else { return whole };
    let priced = cost.as_ref().and_then(|cost| cheapest(&cost.read, cost.write?, overhead, total));
    let (tokens, by) = match priced {
        Some(Cheapest { size, deepest: false }) => (size, By::Cheapest),
        Some(Cheapest { size, deepest: true }) => (size.saturating_mul(2), By::Deeper),
        None => (overhead.head_tokens.get(), By::Smallest),
    };
    Part { bytes: unread.bytes_of(tokens).map_or(window, |bytes| bytes.min(window)), by } // map_or: all that is left has the whole window
}

/// The cheapest measured size, and whether it is the deepest one measured while a larger part was left to read.
struct Cheapest {
    size: u64,
    deepest: bool,
}

/// The observation tokens one part reads so that `total` of them cost the least time: as many equal parts as make the
/// sum of their reads and answers smallest, among the sizes whose whole read lies at depths this node has measured.
/// `None` where none does. Equal costs take the smaller part: a stop loses less of it.
fn cheapest(cost: &DepthCost, write: Duration, overhead: PartOverhead, total: NonZeroU64) -> Option<Cheapest> {
    let (total, head) = (total.get(), overhead.head_tokens.get());
    let answer = write.checked_mul(u32::try_from(overhead.answer_tokens).ok()?)?;
    let mut fewest = None;
    let mut best: Option<(Duration, u64, u64)> = None;
    // A part smaller than its own head spends most of its read on the head: never the cheapest, so the search ends there.
    for parts in 1..=total.div_ceil(head) {
        let size = total.div_ceil(parts);
        let Some(read) = head.checked_add(size).and_then(|depth| cost.read(0, depth)) else { continue };
        let Some(whole) = u32::try_from(parts).ok().and_then(|parts| (read + answer).checked_mul(parts)) else { continue };
        fewest.get_or_insert(parts);
        if best.is_none_or(|(least, ..)| whole <= least) {
            best = Some((whole, size, parts));
        }
    }
    best.map(|(_, size, parts)| Cheapest { size, deepest: parts > 1 && fewest == Some(parts) })
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use continuum_sage::decide::{Chunk, DepthBands};

    const HEAD: PartOverhead = PartOverhead { head_tokens: match NonZeroU64::new(600) { Some(head) => head, None => NonZeroU64::MIN }, answer_tokens: 174 };
    /// A window larger than any cluster here.
    const WINDOW: usize = 1_600_000;

    /// A node that read (`size`, how many) chunks from the start, each token costing `us(depth)`, and writes one in `write_ms`.
    fn node((size, chunks): (u64, u64), write_ms: u64, us: impl Fn(u64) -> f64) -> Parts {
        let mut bands = DepthBands::default();
        for at in (0..chunks).map(|i| i * size) {
            bands.observe(Chunk { tokens: size, at, took: Duration::from_micros((size as f64 * us(at + size / 2)) as u64) });
        }
        let Some(read) = bands.measured() else { panic!("chunks were kept") };
        Parts::Measured(Some(Arc::new(ReadCost { read, write: Some(Duration::from_millis(write_ms)) })))
    }

    /// The Intel Mac as measured on 2026-12-29: 25.2 ms a token and 9.0e-4 ms more per token of depth, read to 61k.
    pub(in super::super) fn intel_mac() -> Parts {
        node((2_048, 30), 200, |depth| 25_200.0 + 0.9 * depth as f64)
    }

    /// The next part of `total` tokens, in tokens.
    fn part(parts: &Parts, total: usize) -> (usize, By) {
        let part = next_part(parts, HEAD, Unread { bytes: total * 4, tokens: total as u64 }, WINDOW);
        (if part.bytes == WINDOW { total } else { part.bytes / 4 }, part.by)
    }

    #[test]
    fn where_depth_costs_a_cluster_is_read_in_parts() {
        // what this catches: the whole cluster in one read on a node where a deep token costs twice a shallow one
        // (its least is at 8k to 16k)
        let (size, by) = part(&intel_mac(), 50_000);
        assert!((7_000..=17_000).contains(&size) && by == By::Cheapest, "{size} {by:?}");
        assert_eq!(part(&intel_mac(), 3_000), (3_000, By::Cheapest), "a small cluster is one part");
    }

    #[test]
    fn where_depth_costs_nothing_a_cluster_is_one_part() {
        // what this catches: a part size carried from one node to another instead of measured on each
        assert_eq!(part(&node((512, 700), 15, |_| 2_500.0), 278_000), (278_000, By::Cheapest));
    }

    #[test]
    fn a_quiet_node_measures_by_dreaming() {
        // what this catches: a dream waiting for a measurement only its own reading would make, or a size stuck at the
        // first depth measured
        assert_eq!(part(&Parts::Measured(None), 278_000), (600, By::Smallest));
        let (first, by) = part(&node((400, 3), 15, |_| 2_500.0), 278_000); // that part and its head, read
        assert!(by == By::Deeper && first > 1_100, "{first} {by:?}");
        let (next, by) = part(&node((400, 6), 15, |_| 2_500.0), 278_000);
        assert!(by == By::Deeper && next > first, "{next} after {first}, {by:?}");
    }

    #[test]
    fn an_unmeasured_answer_prices_nothing_and_a_review_has_its_window() {
        // what this catches: an answer taken as free, which makes many tiny parts look cheapest, or a review of her
        // beliefs cut to a part of observations it does not have
        let Parts::Measured(Some(cost)) = intel_mac() else { panic!("measured") };
        let silent = Parts::Measured(Some(Arc::new(ReadCost { write: None, read: cost.read.clone() })));
        assert_eq!(part(&silent, 50_000).1, By::Smallest);
        assert_eq!(next_part(&intel_mac(), HEAD, Unread::default(), 9_000), Part { bytes: 9_000, by: By::Window });
        assert_eq!(next_part(&Parts::Window, HEAD, Unread { bytes: 50_000, tokens: 12_500 }, 9_000), Part { bytes: 9_000, by: By::Window });
    }
}
