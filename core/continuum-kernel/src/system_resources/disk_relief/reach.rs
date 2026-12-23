//! What a pressured volume needs, what it would like, and whether the pools on it could give it.
//!
//! A volume is pressured by everything on it; relief can only ask what the pools and holders on it
//! keep. Two amounts, never one: the bytes that take it out of High (`need`), and the bytes that
//! take it down to Warning, the low water a pass aims for (`wish`). When even the need exceeds all
//! that relief may ask, no pass can bring the volume back: a fact about the target
//! ([`Reach::Beyond`]), said apart from the pressure itself.
//!
//! The M5, 2026-12-23 07:35-08:29Z: a volume at 92% wanted 111 to 124 GB from pools that could give
//! 0.1 GB. 145 passes in 54 minutes freed 96 MB, 79 MB of it captured prompts and decisions a learner
//! was still reading (24 lesson reads then found no capture), and the level never moved.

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
        let over = |ratio: f64| used.saturating_sub((drive.total_bytes as f64 * ratio) as u64);
        Some(Self { level, need: over(DiskPressureLevel::HIGH_AT), wish: over(DiskPressureLevel::WARNING_AT) })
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
