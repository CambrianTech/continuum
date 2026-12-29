//! How much of a cluster one distillation reads, from what a read costs on this node.
//!
//! A generation was filled to its window: 1,835 episodes in 277,866 tokens for one fact (the M5, 2026-12-29), and all of
//! it read again after a stop. A read's token costs more the deeper it lands, and every part pays its own head and
//! answer, so between one long read and many short ones there is a cheapest, and the node's own measurement
//! ([`DepthCost`]) says where. Every part is a fact kept before the next is read.

use std::num::NonZeroU64;
use std::time::Duration;

use continuum_sage::decide::DepthCost;

/// What every part pays whatever it reads: the lens and the prior beliefs before the observations, the answer after.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PartOverhead {
    pub head_tokens: u64,
    pub answer_tokens: u64,
}

/// The observation tokens one part reads so that `total` of them cost the least time: as many equal parts as make the
/// sum of their reads and answers smallest, among the sizes whose whole read lies at depths this node has measured.
/// `None` where none does. Equal costs take the smaller part: a stop loses less of it.
pub(super) fn part_tokens(cost: &DepthCost, write: Duration, overhead: PartOverhead, total: NonZeroU64) -> Option<NonZeroU64> {
    let total = total.get();
    let answer = write.checked_mul(u32::try_from(overhead.answer_tokens).ok()?)?;
    let mut best: Option<(Duration, u64)> = None;
    // A part smaller than its own head spends most of its read on the head: never the cheapest, so the search ends there.
    for parts in 1..=total.div_ceil(overhead.head_tokens.max(1)) {
        let size = total.div_ceil(parts);
        let Some(read) = overhead.head_tokens.checked_add(size).and_then(|depth| cost.read(0, depth)) else { continue };
        let Some(whole) = u32::try_from(parts).ok().and_then(|parts| (read + answer).checked_mul(parts)) else { continue };
        if best.is_none_or(|(least, _)| whole <= least) {
            best = Some((whole, size));
        }
    }
    best.and_then(|(_, size)| NonZeroU64::new(size))
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_sage::decide::{Chunk, DepthBands};

    const HEAD: PartOverhead = PartOverhead { head_tokens: 600, answer_tokens: 174 };

    /// A node that read `chunks` of `size` tokens from the start, each token costing `us(depth)`.
    fn node(size: u64, chunks: u64, us: impl Fn(u64) -> f64) -> DepthCost {
        let mut bands = DepthBands::default();
        for at in (0..chunks).map(|i| i * size) {
            bands.observe(Chunk { tokens: size, at, took: Duration::from_micros((size as f64 * us(at + size / 2)) as u64) });
        }
        let Some(cost) = bands.measured() else { panic!("chunks were kept") };
        cost
    }

    fn part(cost: &DepthCost, write_ms: u64, total: u64) -> Option<u64> {
        part_tokens(cost, Duration::from_millis(write_ms), HEAD, NonZeroU64::new(total)?).map(NonZeroU64::get)
    }

    #[test]
    fn where_depth_costs_a_cluster_is_read_in_parts() {
        // what this catches: the whole cluster in one read on a node where a deep token costs twice a shallow one
        // (the Intel Mac, 2026-12-29: 25.2 ms a token and 9.0e-4 ms more per token of depth, least at 8k to 16k)
        let intel = node(2_048, 30, |depth| 25_200.0 + 0.9 * depth as f64);
        let size = part(&intel, 200, 50_000);
        assert!(size.is_some_and(|size| (7_000..=17_000).contains(&size)), "{size:?}");
        assert_eq!(part(&intel, 200, 3_000), Some(3_000), "a small cluster is one part");
    }

    #[test]
    fn where_depth_costs_nothing_a_cluster_is_one_part() {
        // what this catches: a part size carried from one node to another instead of measured on each
        let flat = node(512, 700, |_| 2_500.0);
        assert_eq!(part(&flat, 15, 278_000), Some(278_000));
    }

    #[test]
    fn a_part_never_reaches_past_the_depths_this_node_has_read() {
        // what this catches: a price for a depth nothing was read at, or a default size where nothing was measured
        let shallow = node(512, 8, |_| 2_500.0); // read to 4,096
        let size = part(&shallow, 15, 278_000);
        assert!(size.is_some_and(|size| size + HEAD.head_tokens <= 4_096 && size > 3_000), "{size:?}");
        let head_unread = node(512, 1, |_| 2_500.0); // read to 512, less than the head alone
        assert_eq!(part(&head_unread, 15, 278_000), None);
    }
}
