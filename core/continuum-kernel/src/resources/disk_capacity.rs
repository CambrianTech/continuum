//! The drive blocks' forms are backed on, as the board's disk axis (UNIFIED-PAGING.md, the flash tier): every region a
//! block's home asks for holds its file's backing on that drive for its life (`topology::Leased`), so the board must
//! know the drive's ceiling and use, or it grants no region at all (the M5, 2026-12-07: a 736-byte span refused
//! `OutOfMemory` with no disk kind on the board). It reads what the disk monitor last published for that drive and
//! starts no probe: `DiskPressureMonitor` owns sampling.

use std::path::PathBuf;

use super::capacity::CapacitySource;
use super::lease::ResourceKind;

pub struct DiskCapacitySource {
    /// Where the flash tier's scratch files are made ([`super::topology::flash_dir`]).
    flash: PathBuf,
}

impl DiskCapacitySource {
    pub fn new(flash: PathBuf) -> Self {
        Self { flash }
    }

    fn drive(&self) -> Option<crate::system_resources::drives::DriveInfo> {
        crate::system_resources::DiskPressureMonitor::volume_for(&self.flash)
    }
}

impl CapacitySource for DiskCapacitySource {
    fn kind(&self) -> ResourceKind {
        ResourceKind::Disk
    }

    /// The drive's bytes up to the line every write on it is admitted under (`ensure_projected_disk_capacity`: 95%),
    /// so a block never takes the drive past what a deploy or a build may use. No published sample yet: nothing to
    /// grant against, so 0, and a region waits for the monitor's first publish.
    fn ceiling_bytes(&self) -> u64 {
        match self.drive() {
            Some(drive) => ceiling(drive.total_bytes),
            None => 0, // the trait's no-sample value: a ceiling of nothing grants nothing until the monitor publishes
        }
    }

    /// Everyone's bytes on the drive as last published, `total − available`.
    fn used_bytes(&self) -> u64 {
        match self.drive() {
            Some(drive) => drive.total_bytes.saturating_sub(drive.available_bytes),
            None => 0, // the trait's no-sample value: nothing is counted used before the monitor publishes
        }
    }
}

/// `total` bytes up to the write rule's admitted share, floored (a share of `total` never exceeds it, so no overflow).
fn ceiling(total: u64) -> u64 {
    let basis = crate::paging::pool::DISK_CAPACITY_REFUSAL_BASIS_POINTS;
    total / 10_000 * basis + total % 10_000 * basis / 10_000
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a disk ceiling looser than the write rule, so blocks' backing could take the drive past what
    // a deploy may use, or tighter, so blocks are refused on a drive that admits writes.
    #[test]
    fn the_disk_ceiling_is_the_write_rules_line() {
        let total = 1_000_000;
        assert!(crate::paging::pool::ensure_projected_disk_capacity("t", ceiling(total), total, 0).is_ok());
        assert!(crate::paging::pool::ensure_projected_disk_capacity("t", ceiling(total) + 1, total, 0).is_err());
    }
}
