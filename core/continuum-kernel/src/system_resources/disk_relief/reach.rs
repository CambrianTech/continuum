//! What a pressured volume needs, what it would like, and whether the pools on it could give it.
//!
//! A volume is pressured by everything on it; relief can only ask what the pools and holders on it
//! keep. Two amounts, never one: the bytes that take it out of High (`need`), and the bytes that
//! take it down to Warning, the low water a pass aims for (`wish`). When even the need exceeds all
//! that relief may ask, no pass can bring the volume back: a fact about the target
//! ([`Reach::Beyond`]), said apart from the pressure itself.
//!
//! The M5, 2026-12-23 07:35-08:29Z: a volume at 92% wanted 111 to 124 GB from pools that could give
//! 0.1 GB. 145 passes in 54 minutes freed 96 MB, 79 MB of it captured prompts and decisions, and the
//! level never moved. In the same span 24 lesson reads found no capture; in the next hour, below High,
//! none did. That is a correlation in time: the evicted generations and the missing captures were not
//! joined by key on the M5 (the mechanism is proven by Codex's regression test on the capture side).

use super::super::disk_pressure::DiskPressureLevel;
use super::super::drives::DriveInfo;

/// The room one pressured volume is short of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    pub level: DiskPressureLevel,
    /// The bytes that take it out of High.
    pub need: u64,
    /// The bytes that take it below Warning: what a pass asks remakeable bytes for.
    pub wish: u64,
}

impl Room {
    /// What `drive` is short of, when it is at High or above.
    pub fn short_on(drive: &DriveInfo) -> Option<Self> {
        if drive.total_bytes == 0 {
            return None;
        }
        let used = drive.total_bytes.saturating_sub(drive.available_bytes);
        let level = DiskPressureLevel::from_pressure(used as f64 / drive.total_bytes as f64);
        if !matches!(level, DiskPressureLevel::High | DiskPressureLevel::Critical) {
            return None;
        }
        Some(Self { level, need: over(drive.total_bytes, used, DiskPressureLevel::HIGH_AT), wish: over(drive.total_bytes, used, DiskPressureLevel::WARNING_AT) })
    }

    /// Whether `held`, the most the askable pools and holders could give (an upper bound: a pool
    /// rarely gives all it keeps), covers the need.
    pub fn reach(&self, held: Held) -> Reach {
        if held.0 >= self.need {
            Reach::Within
        } else {
            Reach::Beyond { held }
        }
    }
}

/// The fewest bytes that must leave a volume of `total` holding `used` for its used ratio to fall strictly below
/// `ratio`: the levels start AT their ratio (`from_pressure` compares with `>=`), so freeing down to
/// `total * ratio` exactly leaves the volume in the level it was meant to leave. Decided by the same division the
/// classifier does, so the two cannot disagree by a rounding.
fn over(total: u64, used: u64, ratio: f64) -> u64 {
    let below = |kept: u64| (kept as f64 / total as f64) < ratio;
    // The most the volume may hold and still be below `ratio`: near `total * ratio`, settled by the predicate.
    let mut most = ((total as f64 * ratio) as u64).min(total);
    while most > 0 && !below(most) {
        most -= 1;
    }
    while most < total && below(most + 1) {
        most += 1;
    }
    used.saturating_sub(most)
}

/// Bytes kept by what a pass may ask: at most what it could free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Held(pub u64);

/// Whether a pass could take the volume out of High.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach {
    /// What it may ask keeps at least the need.
    Within,
    /// What it may ask keeps less than the need: the rest of the pressure is bytes relief may not
    /// take or no pool keeps, and no pass can give it back.
    Beyond { held: Held },
}

/// One pool or holder a pass asked for room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub pool: String,
    /// What it kept when asked.
    pub held: Held,
    /// What left the drive.
    pub gave: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::system_resources::drives::{DriveKind, DriveRole};

    // what this catches (Codex on #6529 80a1b87e): amounts computed down to `total * ratio`, where the level still
    // holds because levels start AT their ratio. 960 of 1000 freed 60 and was still High; a volume exactly at High
    // needed 0, so it read as within reach with nothing to give. Freeing the need leaves High and one byte less does
    // not; freeing the wish leaves Warning and one byte less does not; on cutoffs that are not whole bytes too.
    #[test]
    fn the_need_leaves_high_and_the_wish_leaves_warning_by_the_classifiers_own_comparison() {
        let level_after = |total: u64, used: u64, freed: u64| DiskPressureLevel::from_pressure((used - freed) as f64 / total as f64);
        for (total, used) in [(1_000u64, 960u64), (1_000, 920), (1_000, 900), (1_001, 950), (997, 900), (3, 3), (926_350_316_544, 852_242_291_220)] {
            let drive = DriveInfo { mount: "/".into(), total_bytes: total, available_bytes: total - used, role: DriveRole::System, kind: DriveKind::Flash };
            let room = Room::short_on(&drive).unwrap_or_else(|| panic!("{used}/{total} is at High or above"));
            assert!(room.need >= 1 && room.wish >= room.need, "{used}/{total}: {room:?}");
            let high_or_above = |level| matches!(level, DiskPressureLevel::High | DiskPressureLevel::Critical);
            assert!(!high_or_above(level_after(total, used, room.need)), "{used}/{total}: freeing the need leaves High");
            assert!(high_or_above(level_after(total, used, room.need - 1)), "{used}/{total}: one byte short does not");
            let warning_or_above = |level| level != DiskPressureLevel::from_pressure(0.0);
            assert!(!warning_or_above(level_after(total, used, room.wish)), "{used}/{total}: freeing the wish leaves Warning");
            assert!(warning_or_above(level_after(total, used, room.wish - 1)), "{used}/{total}: one byte short does not");
        }
        let exactly_high = Room::short_on(&DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: 100, role: DriveRole::System, kind: DriveKind::Flash }).expect("900/1000 is High");
        assert_eq!((exactly_high.need, exactly_high.reach(Held(0))), (1, Reach::Beyond { held: Held(0) }), "at exactly High with nothing to give, the target is beyond reach");
        assert!(Room::short_on(&DriveInfo { mount: "/".into(), total_bytes: 1_000, available_bytes: 101, role: DriveRole::System, kind: DriveKind::Flash }).is_none(), "899/1000 is below High");
    }
}
