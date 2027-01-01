use std::time::Duration;

use super::*;
use crate::resources::capacity::MockCapacitySource;
use crate::resources::daemon::DaemonConfig;
use crate::resources::governor::GovernorConfig;

fn daemon(ram: u64, disk: u64) -> Arc<ResourceDaemon> {
    board(ResourceKind::Ram, ram, disk)
}

/// A board with `bytes` on the memory axis `memory` and `disk` on the temp volume.
fn board(memory: ResourceKind, bytes: u64, disk: u64) -> Arc<ResourceDaemon> {
    ResourceDaemon::start(
        vec![Arc::new(MockCapacitySource::new(memory, bytes)), Arc::new(MockCapacitySource::new(ResourceKind::Disk(crate::system_resources::volume::Volume::temp()), disk))],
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
async fn each_region_is_a_lease_on_the_fastest_tier_the_board_has_room_on_now() -> std::io::Result<()> {
    let daemon = daemon(64 * 1024, 1 << 20);
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[super::scratch::Scratch::of_test_dir(dir.path())]);
    let Ok(first) = topology.region(48 * 1024) else { panic!("test: memory has room") };
    assert_eq!(first.tier(), TierKind::Ram);
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (48 * 1024, 48 * 1024), "in memory: leased as memory and as its file's backing");
    let Ok(second) = topology.region(32 * 1024) else { panic!("test: flash has room") };
    assert_eq!(second.tier(), TierKind::Flash, "memory is full now: the next region starts on flash");
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (48 * 1024, 80 * 1024), "on flash: its backing only");
    drop(first);
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, ResourceKind::Disk(crate::system_resources::volume::Volume::temp()))), (0, 32 * 1024), "both leases went with their region");
    let Ok(third) = topology.region(32 * 1024) else { panic!("test: memory has room again") };
    assert_eq!(third.tier(), TierKind::Ram, "memory given back is chosen again at once");
    // A live scratch file is either nameless or inaccessible to another reader.
    for entry in std::fs::read_dir(dir.path())? {
        assert!(std::fs::File::open(entry?.path()).is_err(), "scratch must be private to its mapping");
    }
    drop((second, third));
    assert_eq!(std::fs::read_dir(dir.path())?.count(), 0, "no backing survives its last region");
    Ok(())
}

// what this catches: the M5 2027-01-01 08:36Z, forms of 39,898 and 45,888 bytes refused for an hour because the
// drive's last bytes went to files that never asked. A working form's measured peak is a floor a named file's
// growth stops short of, a refused form's request counts at once, and the floor is gone a window after the need.
#[tokio::test]
async fn working_forms_keep_a_measured_floor_that_named_files_stop_short_of() {
    const K: usize = 1024;
    let disk = ResourceKind::Disk(crate::system_resources::volume::Volume::temp());
    let board = daemon(1 << 20, 64 * K as u64);
    let (Ok(dir), Ok(named)) = (tempfile::tempdir(), tempfile::tempdir()) else { panic!("test: two temp dirs") };
    let topology = Topology::new(Arc::clone(&board), TierKind::Ram, &[super::scratch::Scratch::of_test_dir(dir.path())]);
    let Ok(form) = topology.region(48 * K) else { panic!("test: the volume has room for a form") };
    drop(form);
    assert_eq!(granted(&board, disk), 0, "the form is gone");
    assert!(matches!(topology.create_named(&named.path().join("a"), 32 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "the peak is still kept for the next form");
    let Ok(small) = topology.create_named(&named.path().join("b"), 16 * K) else { panic!("test: room beside the floor") };
    let Ok(again) = topology.region(48 * K) else { panic!("test: the floor is the form's own") };
    drop(again);
    // A form larger than any before it, refused: its request is the floor before anything is granted.
    assert!(matches!(topology.region(56 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })));
    drop(small);
    assert!(matches!(topology.create_named(&named.path().join("c"), 16 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "the bytes a named file gave back are the refused form's");
    let Ok(large) = topology.region(56 * K) else { panic!("test: the refused form finds its room") };
    drop(large);
    // Two windows with nothing held: the floor follows the need down.
    close_working_window(&board);
    close_working_window(&board);
    assert!(topology.create_named(&named.path().join("d"), 60 * K).is_ok(), "no form needed the volume for a window: it is anyone's");
}

// what this catches (Codex's review of f5d221d0): a refused form's peak republished lower by the next smaller grant, a
// volume that only ever refused keeping its floor for good, and a form whose scratch file could not be made left on
// the count so its floor never falls.
#[tokio::test]
async fn a_refused_peak_lasts_its_window_and_nothing_uncounted_outlives_it() {
    const K: usize = 1024;
    let board = daemon(1 << 20, 64 * K as u64);
    let (Ok(dir), Ok(named)) = (tempfile::tempdir(), tempfile::tempdir()) else { panic!("test: two temp dirs") };
    let topology = Topology::new(Arc::clone(&board), TierKind::Ram, &[super::scratch::Scratch::of_test_dir(dir.path())]);
    let Ok(holds) = topology.create_named(&named.path().join("a"), 16 * K) else { panic!("test: a named file") };
    assert!(matches!(topology.region(56 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "48 KiB are free");
    let Ok(smaller) = topology.region(8 * K) else { panic!("test: a smaller form fits") };
    drop((smaller, holds));
    assert!(matches!(topology.create_named(&named.path().join("b"), 16 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "the refused 56 KiB are still kept after a smaller grant");
    close_working_window(&board);
    close_working_window(&board);
    assert!(topology.create_named(&named.path().join("c"), 60 * K).is_ok(), "a peak nobody asked for again is gone");

    // A volume that only ever refused closes too, and a form whose scratch file cannot be made is not left counted.
    let board = daemon(1 << 20, 64 * K as u64);
    let Ok(gone) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let scratch = super::scratch::Scratch::of_test_dir(gone.path());
    let topology = Topology::new(Arc::clone(&board), TierKind::Ram, &[scratch]);
    assert!(matches!(topology.region(80 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })));
    drop(gone);
    assert!(matches!(topology.region(8 * K), Err(refused) if !matches!(refused, RegionRefusal::NoRoom { .. })), "its directory is gone: the grant had no file to back");
    close_working_window(&board);
    close_working_window(&board);
    assert!(topology.create_named(&named.path().join("d"), 60 * K).is_ok(), "neither the refusal nor the failed mapping holds the volume");
}

// what this catches: a window closing beside a grant registering the older, lower floor over the newer one.
#[tokio::test]
async fn a_window_closing_beside_grants_never_leaves_a_floor_below_what_is_held() {
    const K: usize = 1024;
    let board = daemon(1 << 20, 64 * K as u64);
    let (Ok(dir), Ok(named)) = (tempfile::tempdir(), tempfile::tempdir()) else { panic!("test: two temp dirs") };
    let topology = Arc::new(Topology::new(Arc::clone(&board), TierKind::Ram, &[super::scratch::Scratch::of_test_dir(dir.path())]));
    let granting = Arc::clone(&topology);
    let grants = std::thread::spawn(move || (0..200).filter(|_| granting.region(32 * K).is_ok()).count());
    for _ in 0..200 {
        close_working_window(&board);
    }
    let Ok(granted) = grants.join() else { panic!("test: the granting thread") };
    assert_eq!(granted, 200, "a closing window refuses no form");
    let Ok(held) = topology.region(32 * K) else { panic!("test: a form") };
    close_working_window(&board);
    close_working_window(&board);
    drop(held);
    assert!(matches!(topology.create_named(&named.path().join("a"), 40 * K), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "the form held across both closes is still the floor");
}

// what this catches: the 5090 on 2026-12-14, C: past its line refusing every region 1,238 times
// (`settle.inference_failed Region(NoRoom)`) while D: had 7.9 TB free. Each volume is its own disk axis:
// a region's backing goes to the first volume in placement order whose axis has room, and is refused only
// when none has.
#[tokio::test]
async fn a_full_volume_places_the_backing_on_the_next_one_with_room() {
    use crate::system_resources::volume::Volume;
    let (full, roomy) = (Volume::fake(0xc0), Volume::fake(0xd0));
    let daemon = ResourceDaemon::start(
        vec![
            Arc::new(MockCapacitySource::new(ResourceKind::Ram, 0)),
            Arc::new(MockCapacitySource::new(ResourceKind::Disk(full), 1024)), // below one region: full for it
            Arc::new(MockCapacitySource::new(ResourceKind::Disk(roomy), 1 << 20)),
        ],
        vec![],
        DaemonConfig { tick_interval: Duration::from_millis(20), min_reclaim_budget: Duration::from_millis(100), governor: GovernorConfig { min_dwell_ms: 0, graceful_grace_ms: 50 } },
    );
    let (Ok(c), Ok(d)) = (tempfile::tempdir(), tempfile::tempdir()) else { panic!("test: two temp dirs") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[Scratch::on(full, c.path()), Scratch::on(roomy, d.path())]);
    let Ok(region) = topology.region(4096) else { panic!("the second volume has room") };
    assert_eq!(region.tier(), TierKind::Flash);
    assert_eq!((granted(&daemon, ResourceKind::Disk(full)), granted(&daemon, ResourceKind::Disk(roomy))), (0, 4096), "backed on the volume with room");
    drop(region);
    let only_full = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[Scratch::on(full, c.path())]);
    assert!(matches!(only_full.region(4096), Err(RegionRefusal::NoRoom { tier: TierKind::Flash, .. })), "no volume with room: refused");
}

// what this catches: Codex on #6420 at c21e8e3aae. A turn refused device memory waited on the flash tier, so free
// disk woke it at once into the same refusal. Room is read on the tier and for the consumer that were refused.
#[tokio::test]
async fn room_is_read_on_the_refused_tier_never_on_free_disk() {
    let daemon = daemon(16 * 1024, 1 << 30);
    assert!(!room_for(&daemon, "genes", TierKind::Ram, 64 * 1024), "memory is short, however much disk is free");
    assert!(room_for(&daemon, "genes", TierKind::Ram, 8 * 1024), "room on the refused tier wakes it");
}

// what this catches: a mapping another process made (a camera's frame block) held by the core outside the one
// ledger, admitted with no memory for it, or still charged after its last holder dropped. It is leased as memory
// only (its drive bytes are its maker's), refused whole when memory has no room, and its lease goes with the region.
#[tokio::test]
async fn a_mapping_another_holder_made_is_charged_as_memory_and_refused_without_room() {
    use continuum_blocks::{MappedRegion, RegionRefusal};
    let daemon = daemon(64 * 1024, 1 << 20);
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[super::scratch::Scratch::of_test_dir(dir.path())]);
    let disk = ResourceKind::Disk(crate::system_resources::volume::Volume::temp());
    let made = |name: &str, bytes: usize| match MappedRegion::create(&dir.path().join(name), bytes) {
        Ok(made) => made,
        Err(refused) => panic!("test: the maker's mapping: {refused}"),
    };
    let (_block, _large) = (made("block", 48 * 1024), made("large", 32 * 1024));
    let open = |name: &str, bytes: usize| match MappedRegion::open(&dir.path().join(name), bytes) {
        Ok(opened) => opened,
        Err(refused) => panic!("test: opening the maker's file: {refused}"),
    };
    let Ok(held) = topology.opened(open("block", 48 * 1024)) else { panic!("test: memory has room") };
    assert_eq!((held.tier(), held.len()), (TierKind::Ram, 48 * 1024));
    assert_eq!((granted(&daemon, ResourceKind::Ram), granted(&daemon, disk)), (48 * 1024, 0), "memory only: the file is its maker's");
    let refused = topology.opened(open("large", 32 * 1024));
    assert!(matches!(refused, Err(RegionRefusal::NoRoom { bytes: 32768, tier: TierKind::Ram })), "16 KiB of memory left: not admitted");
    assert_eq!(granted(&daemon, ResourceKind::Ram), 48 * 1024, "a refused mapping holds nothing");
    drop(held);
    assert_eq!(granted(&daemon, ResourceKind::Ram), 0, "the lease went with the region");
}

// what this catches: device memory an adapter allocates itself (a discrete device's upload of a frame, a
// submission's workspace) held outside the one ledger, admitted with no room, released while a holder still
// reads it, or one generation's release taking another's claim. A hold is a lease on the node's memory axis and
// on nothing else (no scratch, no host bytes); refused whole when the axis is short; a shared hold goes back
// with its LAST holder; two uploads are two claims, each released by its own drop.
#[tokio::test]
async fn memory_a_device_allocates_is_a_claim_released_by_its_last_holder() {
    use continuum_blocks::RegionRefusal;
    let daemon = board(ResourceKind::Vram, 64 * 1024, 1 << 20);
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Vram, &[super::scratch::Scratch::of_test_dir(dir.path())]);
    let disk = ResourceKind::Disk(crate::system_resources::volume::Volume::temp());
    let Ok(upload) = topology.held(40 * 1024) else { panic!("test: the device axis has room") };
    assert_eq!((upload.tier(), upload.bytes()), (TierKind::Vram, 40 * 1024));
    assert_eq!((granted(&daemon, ResourceKind::Vram), granted(&daemon, disk)), (40 * 1024, 0), "device memory only: no backing on a drive");
    assert!(matches!(topology.held(32 * 1024), Err(RegionRefusal::NoRoom { bytes: 32768, tier: TierKind::Vram })), "24 KiB left: refused before anything is allocated");
    assert!(matches!(topology.held(0), Err(RegionRefusal::Empty)));
    assert_eq!(granted(&daemon, ResourceKind::Vram), 40 * 1024, "a refused hold holds nothing");
    let (first, second) = (Arc::new(upload), topology.held(16 * 1024));
    let Ok(newer) = second else { panic!("test: the next generation's upload fits beside the first") };
    let reader = Arc::clone(&first);
    drop(first);
    assert_eq!(granted(&daemon, ResourceKind::Vram), 56 * 1024, "a submission still reads the upload: its claim stays");
    drop(newer);
    assert_eq!(granted(&daemon, ResourceKind::Vram), 40 * 1024, "the newer generation's release took only its own claim");
    drop(reader);
    assert_eq!(granted(&daemon, ResourceKind::Vram), 0, "the last holder gone: the claim went with it");
}

// A sparse file can fault long after creation. Refusal precedes creation and returns every earlier claim.
#[tokio::test]
async fn named_backing_uses_its_parent_volume_and_unwinds_every_refusal() {
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let path = dir.path().join("named");
    let disk = ResourceKind::Disk(crate::system_resources::volume::Volume::temp());
    const N: usize = 65536;
    for (ram, flash, short) in [(2 * N, N - 1, TierKind::Flash), (N - 1, 2 * N, TierKind::Ram)] {
        let board = daemon(ram as u64, flash as u64);
        let topology = Topology::new(Arc::clone(&board), TierKind::Ram, &[]);
        assert!(matches!(topology.create_named(&path, N), Err(RegionRefusal::NoRoom { bytes: N, tier }) if tier == short));
        assert!(!path.exists());
        assert_eq!((granted(&board, disk), granted(&board, ResourceKind::Ram)), (0, 0));
    }
    let board = daemon(2 * N as u64, 2 * N as u64);
    let topology = Topology::new(Arc::clone(&board), TierKind::Ram, &[]);
    assert!(matches!(topology.create_named(&path, 0), Err(RegionRefusal::Empty)));
    let Ok(region) = topology.create_named(&path, N) else { panic!("test: both grants") };
    let first = Arc::new(region);
    let reader = Arc::clone(&first);
    drop(first);
    assert!(matches!(topology.create_named(&path, N), Err(RegionRefusal::Mapping(e)) if e.kind() == std::io::ErrorKind::AlreadyExists));
    assert_eq!((granted(&board, disk), granted(&board, ResourceKind::Ram)), (N as u64, N as u64));
    drop(reader);
    assert_eq!((granted(&board, disk), granted(&board, ResourceKind::Ram)), (0, 0));
}

// what this catches (IntelMac, 2026-12-29): a camera's frame refused for "no room for 35376 bytes on Flash", its working
// rows asking the drive for a backing nothing would read again, so a full drive took a mind's sight; tight memory taking
// it instead; the charge going before the last reader; and host bytes charged to a device's own memory.
#[tokio::test]
async fn working_memory_needs_a_drive_only_when_memory_has_no_room() {
    let Ok(page) = continuum_host::page::size() else { panic!("test: a page size") };
    let disk = ResourceKind::Disk(crate::system_resources::volume::Volume::temp());
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let on = |daemon: &Arc<ResourceDaemon>, tier| Topology::new(Arc::clone(daemon), tier, &[Scratch::of_test_dir(dir.path())]);

    let full = daemon(8 * page as u64, 1); // a byte: the axis is on the board, with no room
    let Ok(rows) = on(&full, TierKind::Ram).working(1) else { panic!("a full drive refused working memory") };
    assert_eq!((rows.tier(), rows.len()), (TierKind::Ram, page), "whole pages, in memory");
    let first = Arc::new(rows);
    let reader = Arc::clone(&first);
    drop(first);
    assert_eq!((granted(&full, ResourceKind::Ram), granted(&full, disk)), (page as u64, 0), "charged while a reader holds it");
    drop(reader);
    assert_eq!(granted(&full, ResourceKind::Ram), 0);

    let tight = daemon(1, 8 * page as u64);
    let Ok(rows) = on(&tight, TierKind::Ram).working(page) else { panic!("tight memory refused working memory with a drive free") };
    assert_eq!(rows.tier(), TierKind::Flash);

    let neither = daemon(1, 1);
    assert!(matches!(on(&neither, TierKind::Ram).working(page), Err(RegionRefusal::NoRoom { bytes, .. }) if bytes == page));
    let device = board(ResourceKind::Vram, 8 * page as u64, 1);
    assert!(matches!(on(&device, TierKind::Vram).working(page), Err(RegionRefusal::NotHost { tier: TierKind::Vram })));
    assert_eq!(granted(&device, ResourceKind::Vram), 0, "refused with nothing held");
}

// what this catches: a pager moving bytes whose hold was taken on one tier, so the charge stays where the bytes left.
#[tokio::test]
async fn a_hold_refuses_to_move_its_bytes_to_another_tier() {
    use continuum_blocks::{Claim, ClaimRefused, Placement};
    let daemon = daemon(1 << 20, 0);
    let topology = Topology::new(Arc::clone(&daemon), TierKind::Ram, &[]);
    let Ok(mut hold) = topology.held(4096) else { panic!("test: memory has room") };
    assert_eq!(hold.reserve(Placement::Resident(TierKind::Ram)), Ok(()));
    for elsewhere in [Placement::Paged, Placement::Resident(TierKind::Flash), Placement::Resident(TierKind::Vram)] {
        assert_eq!(hold.reserve(elsewhere), Err(ClaimRefused { to: elsewhere }));
    }
    assert_eq!(granted(&daemon, ResourceKind::Ram), 4096);
}
