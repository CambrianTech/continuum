//! Boot phase 19: the OOM guard, a subscriber to the memory authority.
//!
//! It measures nothing: every snapshot the `MemoryPressureMonitor` publishes carries the process's RSS and
//! the host's total, and the guard reads them as they come. Before this it ran its own 10 s timer over
//! private `sysinfo` reads, and the IPC path refreshed the process table twice per command to attribute RSS
//! to commands, a number its own comments called noise; each wrote stderr, which launchd sends to
//! service.err.log and nothing rotates (the M5, 2026-12-02: 2.0 GB).
//!
//! It exits when the authority says the host is at `Critical` and the core holds most of the memory in use:
//! then the core is the cause and its exit is the relief, before the OS kills it ungracefully. No threshold
//! of its own (it had 80% of RAM): the authority owns the levels, and "most" is the majority of what is used.
//!
//! The exit is `continuum_host::self_exit`: it says when and why on stderr and runs no destructor. This guard
//! called `std::process::exit`, and on the M5 (2026-12-10 23:33Z) the engine's static destructors logged
//! through a thread-local already destroyed: a panic inside the panic hook, an abort, and no line naming the guard.

use super::*;
use crate::system_resources::PressureLevel;

pub(super) fn spawn_memory_guard(state: &Arc<ServerState>, monitor: &crate::system_resources::MemoryPressureMonitor) {
    let mut snapshots = monitor.subscribe();
    state.rt_handle.spawn(async move {
        let mut peak = 0u64;
        while snapshots.changed().await.is_ok() {
            let (level, rss, total, used) = {
                let snapshot = snapshots.borrow_and_update();
                (snapshot.level, snapshot.rss_bytes, snapshot.total_bytes, snapshot.total_bytes.saturating_sub(snapshot.available_bytes))
            };
            // A new peak is said (a leak climbs past every peak; a working set oscillates under one).
            if rss > peak {
                peak = rss;
                continuum_base::probe!(class = "core.rss.peak", rss_mb = rss >> 20, total_mb = total >> 20, "the core's RSS reached a new peak");
            }
            if level != PressureLevel::Critical || rss <= used / 2 {
                continue;
            }
            continuum_host::self_exit::end("continuum-core", continuum_host::self_exit::Cause::MemoryCritical { rss_bytes: rss, used_bytes: used, total_bytes: total });
        }
    });
}
