use std::time::Duration;

use super::*;
use crate::resources::capacity::MockCapacitySource;
use crate::resources::daemon::DaemonConfig;
use crate::resources::governor::GovernorConfig;

fn daemon(ram: u64, disk: u64) -> Arc<ResourceDaemon> {
    ResourceDaemon::start(
        vec![Arc::new(MockCapacitySource::new(ResourceKind::Ram, ram)), Arc::new(MockCapacitySource::new(ResourceKind::Disk, disk))],
        vec![],
        DaemonConfig { tick_interval: Duration::from_millis(20), min_reclaim_budget: Duration::from_millis(100), governor: GovernorConfig { min_dwell_ms: 0, graceful_grace_ms: 50 } },
    )
}

pub(super) fn granted(daemon: &ResourceDaemon, kind: ResourceKind) -> u64 {
    let board = daemon.board();
    let Some(ledger) = board.kinds.iter().find(|k| k.kind == kind) else { panic!("test: the board carries {kind:?}") };
    ledger.granted_bytes
}

// what this catches: a region of forms outside the one ledger (a private pool), a tier chosen once at launch, or a
// lease that outlives its region. Each region is a lease on the board, on memory while the board has room for it and
// on flash once it does not; dropping the region returns its lease.
#[tokio::test]
async fn each_region_is_a_lease_on_the_fastest_tier_the_board_has_room_on_now() {
    let daemon = daemon(64 * 1024, 1 << 20);
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let Ok(topology) = Topology::new(Arc::clone(&daemon), TierKind::Ram, dir.path().to_path_buf()) else { panic!("test: its flash dir") };
    let Ok(first) = topology.region(48 * 1024) else { panic!("test: memory has room") };
    assert_eq!(first.tier(), TierKind::Ram);
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk)), (48 * 1024, 48 * 1024), "in memory: leased as memory and as its file's backing");
    let Ok(second) = topology.region(32 * 1024) else { panic!("test: flash has room") };
    assert_eq!(second.tier(), TierKind::Flash, "memory is full now: the next region starts on flash");
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk)), (48 * 1024, 80 * 1024), "on flash: its backing only");
    drop(first);
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk)), (0, 32 * 1024), "both leases went with their region");
    let Ok(third) = topology.region(32 * 1024) else { panic!("test: memory has room again") };
    assert_eq!(third.tier(), TierKind::Ram, "memory given back is chosen again at once");
    assert!(std::fs::read_dir(dir.path()).is_ok_and(|mut entries| entries.next().is_none()), "scratch files have no names");
    drop((second, third));
}
