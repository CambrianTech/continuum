//! Every transfer of a mind's blocks, timed where it happens: the one place the engine asks its tier to move her
//! (`Tier::begin`), so each swap leaves a receipt of how it moved and how long it took (MIND-PARTS §7: `engine/swap`).
//! The M5 and the 5090 differed in exactly this on 2026-11-29: a four-stream Core held nobody by pointer, and the 5090's
//! CUDA copied rows, at 1.2-2.4 s a round trip. Without a receipt per move, only replay could say which.

use std::time::{Duration, Instant};

use crate::persona::MindId;
use crate::residency::{By, Direction, Fence, FenceTag, Landed, Tier, TierRefusal, Traffic};

/// One transfer of a mind's blocks, as it landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Swapped {
    pub tag: FenceTag,
    pub by: By,
    /// From asking the tier to its fence: the whole move where the tier's moves are synchronous (the unified tier).
    pub took: Duration,
    /// What it copied.
    pub traffic: Traffic,
    /// Her earlier moves that landed by the time this one began, device-timed.
    pub landed: Landed,
}

/// The engine's moves since its owner last took them.
#[derive(Debug, Default)]
pub(super) struct Moves {
    landed: Vec<Swapped>,
}

impl Moves {
    /// Ask `tier` to move `mind`'s `blocks` in `direction`, and keep the receipt of the move it began.
    pub(super) fn begin<T: Tier>(&mut self, tier: &mut T, mind: MindId, blocks: &mut T::Blocks, direction: Direction) -> Result<T::Fence, TierRefusal> {
        let asked = Instant::now();
        let fence = tier.begin(mind, blocks, direction)?;
        self.landed.push(Swapped { tag: fence.tag(), by: fence.by(), took: asked.elapsed(), traffic: fence.traffic(), landed: fence.landed() });
        Ok(fence)
    }

    /// The moves since the last call, oldest first; none are kept.
    pub(super) fn take(&mut self) -> std::vec::Drain<'_, Swapped> {
        self.landed.drain(..)
    }
}
