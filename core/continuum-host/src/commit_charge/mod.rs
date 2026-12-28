//! The system-wide COMMIT CHARGE: the bytes the OS has promised to back, resident or not. On
//! Windows it is what pagefile overcommit binds against: a box under load can commit far past
//! what a free-RAM read suggests and thrash silently (the 2026-08-01 incident: 95.9 GB committed
//! on a 63 GB box, fetch collapsed 2.5 GB/s to 205 MB/s with no OOM anywhere). macOS and Linux do
//! not balloon a pagefile in this shape, so there is no reading: unknown, never zero. What differs
//! by OS is only the call: Windows `GetPerformanceInfo`.

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod os;

/// The commit charge in bytes; `None` = no reading (a read failure, or an OS where commit is not
/// the binding regime).
pub fn commit_charge_bytes() -> Option<u64> {
    os::commit_charge_bytes()
}
