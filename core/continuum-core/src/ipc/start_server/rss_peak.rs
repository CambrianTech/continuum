//! Boot phase 19: the core's RSS peak, a subscriber to the memory authority.
//!
//! It measures nothing: every snapshot the `MemoryPressureMonitor` publishes carries the process's RSS, and a new
//! peak is said (a leak climbs past every peak; a working set oscillates under one).
//!
//! It once ended the core when the authority read `Critical` and the core held most of the memory in use. On the
//! Core that is ordinary serving: the core IS the workload (the model's weights and every mind's K/V), and nothing
//! relaunched it, so each reading was an outage. On the M5 it ended the core four times (2026-12-11 11:17Z, 12-12
//! 01:28Z, 09:48Z, and 11:04Z four minutes after a start, when the swap axis read 7.5 of 8 GB of inert swap as
//! Critical before it had a rate). Relief under pressure is the authority's own shedding and the block layer paging
//! minds down, never the end of the serving process.

use super::*;

pub(super) fn spawn_rss_peak(state: &Arc<ServerState>, monitor: &crate::system_resources::MemoryPressureMonitor) {
    let mut snapshots = monitor.subscribe();
    state.rt_handle.spawn(async move {
        let mut peak = 0u64;
        while snapshots.changed().await.is_ok() {
            let (rss, total) = {
                let snapshot = snapshots.borrow_and_update();
                (snapshot.rss_bytes, snapshot.total_bytes)
            };
            if rss > peak {
                peak = rss;
                continuum_base::probe!(class = "core.rss.peak", rss_mb = rss >> 20, total_mb = total >> 20, "the core's RSS reached a new peak");
            }
        }
    });
}
