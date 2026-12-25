//! What a tile of her reply takes, priced at both ends of what it can be: one row, and the widest tile the engine runs.
//! The one place a tile's rows and bytes are turned into each other: the engine sizes a seat's tile within a [`Fit`] by
//! it, and the trainer sizes each lesson's from what her elastic workspace holds. How many units fit a room is SAGE's
//! ([`Linear`]); a tile's part is its two ends.
//!
//! A tile's bytes are not a multiple of its rows: part of them is there at any size (64 rows of a 40-layer Qwen4 asked
//! 79 MiB and 128 asked 147, the M5, 2026-12-25), so a price scaled down from one end promises room the tile outgrows.

use std::num::{NonZeroU32, NonZeroU64};
use std::ops::RangeInclusive;

use continuum_sage::decide::{Fits, Linear};
use continuum_sage::place::Bytes;

use super::{leased, Fit, MemoryRow, Price};
use crate::resources::ResourceKind;

/// The bytes a tile takes, from its least rows to its most.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TileLine {
    least: NonZeroU32,
    most: NonZeroU32,
    /// The bytes at the most rows, as priced.
    want: u64,
    /// The bytes at the least rows, and at each row past them, rounded up.
    past_least: Linear<Bytes>,
}

impl TileLine {
    /// The line through a tile of `least` rows and one of `most`, each with its bytes.
    pub fn new((least, floor): (NonZeroU32, u64), (most, want): (NonZeroU32, u64)) -> Self {
        let per_unit = match NonZeroU64::new(u64::from(most.get().saturating_sub(least.get()))) {
            Some(rows) => want.saturating_sub(floor).div_ceil(rows.get()),
            None => 0, // one size: no row past it
        };
        Self { least, most, want, past_least: Linear { fixed: Bytes(floor), per_unit: Bytes(per_unit) } }
    }

    /// What the workspace of a tile leases of the device, between two prices.
    pub fn workspace(least: &Price<MemoryRow>, most: &Price<MemoryRow>) -> Self {
        let bytes = |price: &Price<MemoryRow>| counted(leased(&price.workspace, ResourceKind::Vram));
        Self::new((least.tile, bytes(least)), (most.tile, bytes(most)))
    }

    /// The least a lease for it works with and the most it can use.
    pub fn span(self) -> RangeInclusive<u64> {
        self.past_least.fixed.0.min(self.want)..=self.want
    }

    /// The widest tile within `held` bytes, never below its least.
    pub fn rows_within(self, held: u64) -> NonZeroU32 {
        if held >= self.want {
            return self.most;
        }
        let Some(past) = NonZeroU64::new(u64::from(self.most.get().saturating_sub(self.least.get()))) else { return self.least };
        match self.past_least.within(Bytes(held), 1.0, past) {
            Fits::Whole(rows) | Fits::Part(rows) => match u32::try_from(rows.get()) {
                Ok(rows) => self.least.saturating_add(rows),
                Err(_) => self.most, // never past the rows between the ends, which a u32 counts
            },
            Fits::None => self.least,
        }
    }
}

/// A count of bytes past a `u64` is past every room there is.
fn counted(bytes: Option<u64>) -> u64 {
    match bytes {
        Some(bytes) => bytes,
        None => u64::MAX,
    }
}

impl Fit {
    /// The widest tile whose optimizer and workspace this fit holds, of each kind, between two prices.
    pub fn tile(self, least: &Price<MemoryRow>, most: &Price<MemoryRow>) -> NonZeroU32 {
        let within = |kind, held| {
            let bytes = |price: &Price<MemoryRow>| counted(leased(price.optimizer.iter().chain(&price.workspace), kind));
            TileLine::new((least.tile, bytes(least)), (most.tile, bytes(most))).rows_within(held)
        };
        within(ResourceKind::Vram, self.vram).min(within(ResourceKind::Ram, self.ram))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::learning::MemoryRole;

    fn rows(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).expect("test: nonzero") // expect: the test's own precondition
    }

    // what this catches (Joel 12-08, "Goldilocks"; 2026-12-25): a tile follows what her lease holds both ways and stays
    // within it. Scaled through zero from its widest, 60 bytes of a tile whose fixed part is 50 bought 30 rows, which
    // take 80.
    #[test]
    fn a_tile_follows_the_bytes_held_both_ways_and_never_outgrows_them() {
        let takes = |tile: u32| 50 + u64::from(tile); // a fixed part and a byte a row
        let line = TileLine::new((rows(1), takes(1)), (rows(100), takes(100)));
        for held in takes(1)..=takes(100) {
            assert_eq!(takes(line.rows_within(held).get()), held, "the widest tile within what is held, and no wider");
        }
        assert_eq!(line.rows_within(0), rows(1), "less than one row takes: one row");
        assert_eq!(line.rows_within(u64::MAX), rows(100), "whatever is held, a tile is one step at most");
        assert_eq!(line.span(), 51..=150);
        assert_eq!(TileLine::new((rows(1), 0), (rows(512), 0)).rows_within(0), rows(512), "a tile that takes nothing is not cut");
        assert_eq!(TileLine::new((rows(3), 7), (rows(3), 7)).rows_within(6), rows(3), "one size is that size");
    }

    // what this catches: a fit judged by one kind while the other is short, and an optimizer left out of what a tile
    // takes (each pays for the seat; the 5090 12-08, 12.90 GB of workspace with 30 MB grantable).
    #[test]
    fn a_fit_is_the_shorter_of_its_kinds_over_optimizer_and_workspace() {
        let row = |role, host, bytes| MemoryRow { device: "MTL0".into(), buffer_type: "MTL0".into(), role, bytes, host };
        let price = |tile, device, host| Price {
            tile: rows(tile),
            optimizer: vec![row(MemoryRole::OptimizerStatic, false, 10)],
            workspace: vec![row(MemoryRole::SharedComputeGrowth, false, device), row(MemoryRole::SharedComputeGrowth, true, host), row(MemoryRole::SharedComputeHeld, false, 9_000)],
        };
        let (least, most) = (price(1, 1, 1), price(101, 101, 101));
        let tile = |vram, ram| Fit { vram, ram }.tile(&least, &most);
        assert_eq!(tile(111, 101), rows(101), "all of both: her widest");
        assert_eq!(tile(61, 101), rows(51), "the device holds the optimizer and 51 rows; what serving holds is not hers to pay");
        assert_eq!(tile(111, 21), rows(21), "the host is the shorter");
        assert_eq!(tile(0, 0), rows(1), "no room: one row, never none");
    }
}
