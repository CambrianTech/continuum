use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use super::*;
use crate::resources::capacity::MockCapacitySource;
use crate::resources::daemon::DaemonConfig;
use crate::resources::governor::GovernorConfig;
use crate::resources::topology::tests::granted;
use crate::resources::topology::Topology;
use continuum_blocks::Regions;

/// A mind's subtree: regions it says are worth what the test sets.
struct Mind {
    regions: Vec<(Arc<Slab<u32>>, f64)>,
}

impl Subtree<u32> for Mind {
    fn key(&self) -> u32 {
        1
    }
    fn ranked(&self) -> Vec<Ranked<u32>> {
        let mut ranked: Vec<Ranked<u32>> = self.regions.iter().map(|(slab, worth)| Ranked { slab: Arc::clone(slab), worth: *worth }).collect();
        ranked.sort_by(|a, b| b.worth.total_cmp(&a.worth));
        ranked
    }
}

/// What a board reads of memory: its ceiling, what is leased on it, and what is physically used.
struct Reading {
    capacity: u64,
    granted: u64,
    physical: u64,
}

fn memory(Reading { capacity, granted, physical }: Reading) -> KindLedger {
    let available = capacity.saturating_sub(granted.max(physical));
    KindLedger { kind: ResourceKind::Ram, capacity_bytes: capacity, granted_bytes: granted, available_bytes: available, measured_bytes: 0, physical_used_bytes: physical, external_bytes: 0, fixed_bytes: 0, reserved_bytes: 0, ceiling_bytes: capacity, lease_count: 0 }
}

const PAGE: usize = 16 * 1024;

// what this catches: relief that frees the wrong regions, frees more than the excess, ignores a game taking memory, or
// brings back a region nobody will read. Over the ceiling, the least worth goes to flash until the excess is covered;
// with room again, the most worth on flash comes back, one region per board, and a worthless one stays.
#[test]
fn relief_lets_the_least_worth_go_first_and_brings_the_most_worth_back_first() {
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let opened = AtomicU64::new(0);
    let slab = |worth: f64| {
        let n = opened.fetch_add(1, Ordering::Relaxed);
        let Ok(region) = continuum_blocks::Region::mapped(TierKind::Ram, &dir.path().join(n.to_string()), PAGE) else { panic!("test: a region") };
        (Slab::new(n as u32, region), worth)
    };
    let mind = Mind { regions: vec![slab(9.0), slab(1.0), slab(5.0), slab(0.0)] };
    let in_memory = Placement::Resident(TierKind::Ram);
    let (cold, warm, worthless, hot) = (&mind.regions[1].0, &mind.regions[2].0, &mind.regions[3].0, &mind.regions[0].0);

    // a game takes memory: the board reads one and a half regions over its ceiling
    let game = memory(Reading { capacity: 100 * PAGE as u64, granted: 0, physical: 100 * PAGE as u64 + PAGE as u64 + 1 });
    let moved = relieve(&plan(&game, &mind.ranked(), TierKind::Ram));
    assert_eq!(moved.iter().map(|m| (m.worth, m.to)).collect::<Vec<_>>(), vec![(0.0, Placement::Paged), (1.0, Placement::Paged)], "least worth first, only to cover the excess");
    assert!(moved.iter().all(|m| m.refused.is_none()));
    assert_eq!((worthless.placement(), cold.placement(), warm.placement(), hot.placement()), (Placement::Paged, Placement::Paged, in_memory, in_memory));

    // still over by a little: the next board takes the next least
    let still = memory(Reading { capacity: 100 * PAGE as u64, granted: 0, physical: 100 * PAGE as u64 + 1 });
    assert_eq!(relieve(&plan(&still, &mind.ranked(), TierKind::Ram)).iter().map(|m| m.worth).collect::<Vec<_>>(), vec![5.0]);

    // the game stops: room for one region at a time, the most worth on flash first, never the worthless one
    let room = memory(Reading { capacity: 100 * PAGE as u64, granted: 0, physical: 50 * PAGE as u64 });
    assert_eq!(relieve(&plan(&room, &mind.ranked(), TierKind::Ram)).iter().map(|m| (m.worth, m.to)).collect::<Vec<_>>(), vec![(5.0, in_memory)]);
    assert_eq!(relieve(&plan(&room, &mind.ranked(), TierKind::Ram)).iter().map(|m| m.worth).collect::<Vec<_>>(), vec![1.0]);
    assert!(plan(&room, &mind.ranked(), TierKind::Ram).is_empty(), "the worthless region stays on flash");
    assert_eq!(worthless.placement(), Placement::Paged);
}


// what this catches: a demoted region still counted as memory on the board (relief would demote forever), a promoted
// one not counted, or a file-backed region whose drive bytes are never counted (Codex's review of 33c0c6503f). Both
// ledgers move on each move: the backing is held for the region's life, memory only while it is resident.
#[tokio::test]
async fn a_regions_lease_follows_it_between_memory_and_flash() {
    let daemon = ResourceDaemon::start(
        vec![Arc::new(MockCapacitySource::new(ResourceKind::Ram, 1 << 20)), Arc::new(MockCapacitySource::new(ResourceKind::Disk(crate::system_resources::volume::Volume::temp()), 1 << 20))],
        vec![],
        DaemonConfig { tick_interval: Duration::from_millis(20), min_reclaim_budget: Duration::from_millis(100), governor: GovernorConfig { min_dwell_ms: 0, graceful_grace_ms: 50 } },
    );
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[crate::resources::topology::Scratch::of_test_dir(dir.path())]);
    let Ok(region) = topology.region(PAGE) else { panic!("test: memory has room") };
    let slab = Slab::new(7u32, region);
    let page = PAGE as u64;
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (page, page), "in memory, and its file's backing");
    assert_eq!(move_region(&slab, Placement::Paged), Ok(()));
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (0, page), "on flash: the memory lease went, the backing stays");
    assert_eq!(move_region(&slab, Placement::Resident(TierKind::Ram)), Ok(()));
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (page, page), "back: memory leased again");
    drop(slab);
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (0, 0));
}

// what this catches (Codex, review of 4fd8319b51): a promotion that moves the bytes first and leases after, leaving an
// uncharged resident when memory has no room. With memory filled after a demotion, an explicit promotion is refused
// before any byte moves: the region stays paged and neither ledger changes.
#[tokio::test]
async fn a_promotion_with_no_room_in_memory_is_refused_before_anything_moves() {
    let daemon = ResourceDaemon::start(
        vec![Arc::new(MockCapacitySource::new(ResourceKind::Ram, 2 * PAGE as u64)), Arc::new(MockCapacitySource::new(ResourceKind::Disk(crate::system_resources::volume::Volume::temp()), 1 << 20))],
        vec![],
        DaemonConfig { tick_interval: Duration::from_millis(20), min_reclaim_budget: Duration::from_millis(100), governor: GovernorConfig { min_dwell_ms: 0, graceful_grace_ms: 50 } },
    );
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[crate::resources::topology::Scratch::of_test_dir(dir.path())]);
    let Ok(region) = topology.region(PAGE) else { panic!("test: memory has room") };
    let slab = Slab::new(8u32, region);
    assert_eq!(move_region(&slab, Placement::Paged), Ok(()));
    let request = crate::resources::lease::LeaseRequest {
        consumer_id: "a-game".to_owned(),
        kind: ResourceKind::Ram,
        bytes: 2 * PAGE as u64,
        ttl_ms: u64::MAX,
        reclaim_policy: crate::resources::lease::ReclaimPolicy::Pinned,
    };
    let Ok(game) = daemon.acquire_guarded(&request) else { panic!("test: the game takes memory") };
    let before = (granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp())));
    assert_eq!(move_region(&slab, Placement::Resident(TierKind::Ram)), Err(PageRefusal::Unclaimed(Placement::Resident(TierKind::Ram))));
    assert_eq!(slab.placement(), Placement::Paged, "refused before the OS moved a byte");
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), before, "neither ledger moved");
    drop(game);
    assert_eq!(move_region(&slab, Placement::Resident(TierKind::Ram)), Ok(()), "room again: it comes back, charged first");
    assert_eq!(granted(&daemon, ResourceKind::Ram), PAGE as u64);
}
