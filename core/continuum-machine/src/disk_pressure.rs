//! Disk pressure severity — the substrate-wide one ladder, with the tier boundaries that
//! define it. Cut out of the kernel disk-pressure monitor (card 8c8508cf): relief and its
//! drains read the level here; the monitor imports it from here. Same boundaries as memory
//! pressure, so operators learn one ladder.

use serde::Serialize;
use ts_rs::TS;

// =============================================================================
// Pressure levels — mirror memory exactly so operators don't learn two ladders
// =============================================================================

/// Disk pressure severity. Same tier boundaries as memory pressure
/// (`PressureLevel` in `memory_pressure.rs`) — substrate-wide one ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/system/DiskPressureLevel.ts"
)]
#[serde(rename_all = "snake_case")]
pub enum DiskPressureLevel {
    /// < 80 % used. Normal operation.
    Normal,
    /// 80 – 90 %. Log warnings; consider sweeping stale fixtures.
    Warning,
    /// 90 – 95 %. Refuse non-essential downloads; broker may evict cold tiers.
    High,
    /// > 95 %. Emergency: refuse new bulk writes; broker evicts aggressively.
    Critical,
    /// The monitor CANNOT SEE: no mounted volume was found at all. A typed absence
    /// — never derived from a zero-sized reading. Until 2026-09-19 the no-volume
    /// branch announced "UNKNOWN" in a probe and then handed on `(0, 0)`, so the
    /// number said Normal while the words said unknown (Cormac + a027688a's review
    /// of #4185). Ordered last so `level >= High` treats it as hot: an unseen disk
    /// is not a disk with room.
    Unknown,
}

impl DiskPressureLevel {
    /// The level a used/total ratio reads at: the one place the thresholds live, so a writer that
    /// asks "would this write push the volume into pressure" agrees with the monitor.
    pub fn from_pressure(p: f64) -> Self {
        if p >= Self::CRITICAL_AT {
            Self::Critical
        } else if p >= Self::HIGH_AT {
            Self::High
        } else if p >= Self::WARNING_AT {
            Self::Warning
        } else {
            Self::Normal
        }
    }

    /// The used/total ratios the levels start at. Relief at High aims back below `WARNING_AT`.
    pub const WARNING_AT: f64 = 0.80;
    pub const HIGH_AT: f64 = 0.90;
    pub const CRITICAL_AT: f64 = 0.95;

    pub fn to_u8(self) -> u8 {
        match self {
            Self::Normal => 0,
            Self::Warning => 1,
            Self::High => 2,
            Self::Critical => 3,
            Self::Unknown => 4,
        }
    }
}

impl std::fmt::Display for DiskPressureLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Normal => write!(f, "normal"),
            Self::Warning => write!(f, "warning"),
            Self::High => write!(f, "high"),
            Self::Critical => write!(f, "critical"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}
