//! The system-wide commit charge: memory the OS has promised, backed by RAM or its pagefile. It binds only where the
//! OS lets commit run far past physical and then pages silently: Windows (the 2026-08-01 incident: 95.9 GB of commit
//! on a 63 GB box, a fetch collapsing 2.5 GB/s -> 205 MB/s with no OOM anywhere). macOS and Linux do not page that
//! way, so they have no reading and callers bound by their headroom alone. One owner; the call is the Windows
//! adapter's (moved here from the serving daemon's MoE lease, card ea0cc485).

#[cfg_attr(windows, path = "windows.rs")]
#[cfg_attr(not(windows), path = "other.rs")]
mod os;

/// The commit charge in bytes; `None` when this OS has no binding commit regime or the read failed.
pub fn bytes() -> Option<u64> {
    os::bytes()
}
