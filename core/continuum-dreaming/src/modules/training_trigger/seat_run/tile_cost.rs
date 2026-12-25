//! What a tile of her reply takes on the device, as the engine priced it: the one place rows and bytes are turned into
//! each other. Her elastic workspace is declared from it, and each lesson's tile is sized by it from what that holds.

use std::num::{NonZeroU32, NonZeroU64};

use crate::inference::learning::{MemoryRow, Price};

/// A priced tile, the device bytes its workspace leases, and the widest tile her reply runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TileCost {
    tile: NonZeroU32,
    widest: NonZeroU32,
    /// `None`: the tile fits in the buffer serving holds, and nothing is leased for it.
    leased: Option<NonZeroU64>,
}

impl TileCost {
    pub(crate) fn of(price: &Price<MemoryRow>, widest: NonZeroU32) -> Self {
        let leased = price.workspace.iter().filter(|row| !row.host && row.role.leases()).map(|row| row.bytes).sum();
        Self { tile: price.tile, widest, leased: NonZeroU64::new(leased) }
    }

    /// The rows the price is for.
    pub(crate) fn tile(self) -> NonZeroU32 {
        self.tile
    }

    /// The least her workspace lease works with, one row, and the most it can use, her widest tile. `None` when the
    /// tile leases nothing: there is nothing to vary.
    pub(crate) fn span(self) -> Option<std::ops::RangeInclusive<u64>> {
        let row = self.leased?.get().div_ceil(u64::from(self.tile.get()));
        Some(row..=row.saturating_mul(u64::from(self.widest.get())))
    }

    /// The rows a tile learns within `held` bytes, from one to her widest: priced linearly through zero, which
    /// overstates a row (a tile carries a fixed part), so a tile never outgrows what is held. As priced when the tile
    /// leases nothing.
    pub(crate) fn within(self, held: u64) -> NonZeroU32 {
        let Some(leased) = self.leased else { return self.tile };
        let rows = u128::from(held) * u128::from(self.tile.get()) / u128::from(leased.get());
        match u32::try_from(rows).ok().and_then(NonZeroU32::new) {
            Some(rows) => rows.min(self.widest),
            None if rows == 0 => NonZeroU32::MIN,
            None => self.widest, // more rows than a u32 counts
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::inference::learning::MemoryRole;

    fn rows(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).expect("test: nonzero") // expect: the test's own precondition
    }

    /// A tile of `tile` rows priced at `bytes` of device workspace, her reply running tiles of up to `widest`.
    pub(crate) fn cost(tile: u32, bytes: u64, widest: u32) -> TileCost {
        let growth = MemoryRow { device: "MTL0".into(), buffer_type: "MTL0".into(), role: MemoryRole::SharedComputeGrowth, bytes, host: false };
        TileCost::of(&Price { tile: rows(tile), optimizer: Vec::new(), workspace: vec![growth] }, rows(widest))
    }

    // what this catches (Joel 12-08, "Goldilocks"): a lesson's tile follows what her lease holds both ways, never
    // past it, at least one row, and a tile that leases nothing stays as priced.
    #[test]
    fn a_tile_follows_the_bytes_held_both_ways() {
        let priced = cost(64, 64 << 20, 512);
        assert_eq!(priced.within(32 << 20), rows(32), "half the bytes, half the rows");
        assert_eq!(priced.within(256 << 20), rows(256), "room offered: the tile grows past what was priced");
        assert_eq!(priced.within(1), rows(1), "less than a row: one row");
        assert_eq!(cost(64, 0, 512).within(1), rows(64), "a tile that leases nothing stays as priced");
    }

    // what this catches (the M5's 35B, 2026-12-25 16:31Z): the price of one 512-row step read as her whole 4,179-row
    // reply's. The lease that paid for the step then held "the whole reply", and its graph asked 82.4 GB. A price buys
    // its own tile, and no lease buys one wider than the engine runs.
    #[test]
    fn a_price_buys_its_own_tile_and_never_one_wider_than_the_engine_runs() {
        let step = cost(512, 5 << 30, 512);
        assert_eq!(step.within(5 << 30), rows(512), "what one step was priced at buys one step");
        assert_eq!(step.within(u64::MAX), rows(512), "whatever is held, a tile is one step at most");
        assert_eq!(step.span(), Some((10 << 20)..=(5 << 30)), "it wants its widest tile, never the whole reply at once");
        assert_eq!(cost(512, 0, 512).span(), None, "a tile that leases nothing varies nothing");
    }
}
