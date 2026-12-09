#![cfg(test)]

//! Each place's account (card a8df4e33, step 1 part 3): reconciliation through the lease lifecycle, the
//! unmeasured and contradicted cases, a unified pool counted once, holder reads and the probe's gate.

use super::*;
use crate::resources::ledger::{External, PlaceAccount};
use crate::resources::{PhysicalSample, Reading};

fn sample(used: u64, ours: u64, observed: crate::resources::Observed) -> PhysicalSample {
    PhysicalSample { used, ours: Reading::Measured(ours), observed }
}

fn vram(l: &ResourceLeaseLedger) -> PlaceAccount {
    l.accounts().into_iter().find(|account| account.place == ResourceKind::Vram).expect("test: VRAM is its own place")
}

// what this catches (card a8df4e33; Codex on step 1 part 3): the account's placed total drifting from what
// the core holds through a carve, a shrink, a move still in flight or a release, so `unowned` (the
// cutover's gate number) reads a stale placement.
#[test]
fn the_account_reconciles_through_carve_shrink_a_move_in_flight_and_release() {
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Vram, 10_000);
    l.acquire(&req("learning:her", ResourceKind::Vram, 6_000, ReclaimPolicy::Graceful), "reserve".into(), 0).expect("test: fits");
    assert!(l.set_physical_sample(ResourceKind::Vram, sample(9_000, 7_000, obs(1))));
    let check = |l: &ResourceLeaseLedger, placed: u64, why: &str| {
        let account = vram(l);
        assert_eq!(account.placed, placed, "{why}: placed is the core's");
        assert_eq!(account.placed, l.granted(ResourceKind::Vram), "{why}: placed equals what the core holds");
        assert_eq!(account.unowned, Some(7_000 - placed as i64), "{why}: unowned = ours - placed");
        assert_eq!(account.external, External::Measured(2_000), "{why}: external = physical - ours");
    };
    check(&l, 6_000, "acquired");
    l.carve("reserve", &req("learning:her", ResourceKind::Vram, 2_000, ReclaimPolicy::Graceful), "weights", 1).expect("test: carved");
    check(&l, 6_000, "carved: bytes moved between leases, none placed or freed");
    l.shrink("reserve", 1_000).expect("test: shrunk");
    check(&l, 5_000, "shrunk");
    l.make_elastic("reserve", Elastic { floor: 0, want: 0, priority: 1 }).expect("test: elastic");
    let Ok(Asked::Waiting { ask, .. }) = l.ask(&req("serving", ResourceKind::Vram, 7_500, ReclaimPolicy::Pinned), "turn", 2) else {
        panic!("test: the turn waits")
    };
    l.prioritize(ask, 200);
    check(&l, 5_000, "a move asked and not given places nothing new");
    l.release("weights").expect("test: released");
    check(&l, 3_000, "released");
}

// what this catches: a place never sampled read as empty, or a contradiction between the two probes of one
// tick hidden by a saturating subtraction (Fable on the design).
#[test]
fn an_unmeasured_place_is_unavailable_and_a_contradiction_is_named() {
    let mut l = ResourceLeaseLedger::new();
    let account = vram(&l);
    assert_eq!((account.physical, account.ours, account.unowned, account.external), (Reading::Unavailable, Reading::Unavailable, None, External::Unavailable));
    assert!(l.set_physical_sample(ResourceKind::Vram, sample(4_000, 5_000, obs(1))));
    assert_eq!(vram(&l).external, External::OursExceedsPhysical { by: 1_000 });
}

// what this catches: unified memory counted twice, VRAM and RAM each reporting the same physical bytes.
#[test]
fn a_backed_kind_is_counted_once_on_its_pool() {
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Ram, 20_000);
    l.set_capacity(ResourceKind::Vram, 20_000);
    l.set_backing(ResourceKind::Vram, Some(ResourceKind::Ram));
    l.acquire(&req("serving", ResourceKind::Vram, 4_000, ReclaimPolicy::Pinned), "kv".into(), 0).expect("test: fits");
    l.acquire(&req("staging", ResourceKind::Ram, 1_000, ReclaimPolicy::Graceful), "stage".into(), 0).expect("test: fits");
    let places: Vec<ResourceKind> = l.accounts().iter().map(|account| account.place).collect();
    assert!(!places.contains(&ResourceKind::Vram), "VRAM is counted on RAM: {places:?}");
    let ram = l.accounts().into_iter().find(|account| account.place == ResourceKind::Ram).expect("test: RAM");
    assert_eq!(ram.placed, 5_000, "both kinds' placements on the one pool");
    assert_eq!(ram.holders.iter().map(|holder| holder.consumer_id.as_str()).collect::<Vec<_>>(), ["serving", "staging"]);
}

// what this catches (Codex on #6322 at d44d4ccb9): a holder leased before its first read shown as a measured
// zero with a full negative drift; a read then missed (quarantined, a panicking footprint) re-dated as if
// fresh; a holder becoming read not counted as an event for the probe.
#[test]
fn a_holder_is_unread_until_read_and_its_reading_keeps_its_instant_through_missed_polls() {
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Vram, 10_000);
    l.acquire(&req("serving", ResourceKind::Vram, 4_000, ReclaimPolicy::Pinned), "kv".into(), 0).expect("test: fits");
    let holder = |l: &ResourceLeaseLedger| vram(l).holders.into_iter().find(|holder| holder.consumer_id == "serving").expect("test: the lease's holder");
    let before = holder(&l);
    assert_eq!((before.measured, before.drift), (None, None), "leased, never read: no measured zero, no drift");
    let unread = vram(&l).shape();
    l.set_measured("serving", Vec::new(), obs(5));
    let read = holder(&l);
    assert_eq!(read.measured, Some(crate::resources::ledger::HolderReading { bytes: 0, read_at: obs(5) }), "a successful zero is measured");
    assert_eq!(read.drift, Some(-4_000));
    assert!(vram(&l).shape().moved_from(&unread), "becoming read is an event");
    // polls that miss the holder do not call set_measured: its reading keeps the instant it was read
    assert!(l.set_physical_sample(ResourceKind::Vram, sample(6_000, 5_000, obs(9))));
    assert_eq!(holder(&l).measured.map(|reading| reading.read_at), Some(obs(5)), "a missed poll never re-dates the reading");
}

// what this catches (Codex on #6322 at 53334d91f): a daemon poll that read 100 bytes at t1 outside the
// governor lock, ingested after a ResidencyGuard published 120 at t2 under it, restoring the older bytes
// and instant.
#[test]
fn a_footprint_read_that_began_before_the_held_one_is_refused() {
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Vram, 10_000);
    let foot = |bytes| vec![ConsumerFootprint { kind: ResourceKind::Vram, bytes, detail: "kv".into() }];
    assert!(l.set_measured("serving", foot(120), obs(2)), "the guard's publish at t2 lands first");
    assert!(!l.set_measured("serving", foot(100), obs(1)), "the poll begun at t1 lands late and is refused");
    assert_eq!((l.measured_by("serving", ResourceKind::Vram), l.measured_at("serving")), (120, Some(obs(2))), "the newer bytes and instant survive");
    assert!(l.set_measured("serving", foot(130), obs(3)), "a later read replaces it");
    assert_eq!((l.measured_by("serving", ResourceKind::Vram), l.measured_at("serving")), (130, Some(obs(3))));
}

// what this catches: the account probe flooding (a steady or jittering account reported every tick), or
// missing a real move (Fable on the design: one octave of hysteresis from the last REPORTED value).
#[test]
fn the_probe_gate_reports_an_octave_or_a_change_of_shape_and_nothing_less() {
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Vram, 10_000_000);
    l.acquire(&req("serving", ResourceKind::Vram, 1_000, ReclaimPolicy::Pinned), "kv".into(), 0).expect("test: fits");
    let shape_at = |l: &mut ResourceLeaseLedger, ours: u64, nanos: u64| {
        assert!(l.set_physical_sample(ResourceKind::Vram, sample(ours * 2, ours, obs(nanos))));
        vram(l).shape()
    };
    let reported = shape_at(&mut l, 2_000, 1); // unowned 1,000
    assert!(!shape_at(&mut l, 2_000, 2).moved_from(&reported), "steady");
    assert!(!shape_at(&mut l, 2_500, 3).moved_from(&reported), "1.5x jitter inside an octave");
    assert!(!shape_at(&mut l, 1_600, 4).moved_from(&reported), "0.6x jitter inside an octave");
    assert!(shape_at(&mut l, 3_000, 5).moved_from(&reported), "doubled");
    assert!(shape_at(&mut l, 1_500, 6).moved_from(&reported), "halved");
    assert!(shape_at(&mut l, 500, 7).moved_from(&reported), "the sign flipped");
    let zero = shape_at(&mut l, 1_000, 8);
    assert!(!shape_at(&mut l, 1_000, 9).moved_from(&zero), "a steady zero is silent");
    l.acquire(&req("embed", ResourceKind::Vram, 10, ReclaimPolicy::Graceful), "e".into(), 0).expect("test: fits");
    assert!(shape_at(&mut l, 1_000, 10).moved_from(&zero), "a new holder is an event");
}

// what this catches (the M5, 2026-12-09 18:13:58Z, build 9a1bcc407f: ours 8.75 GB beside an RSS of 27.5 GiB,
// 30.2 GiB of mapped weights and storage read as another process's): host memory's account holds this
// process's mapped files, so `external` loses them and `unowned` gains them until a holder places them; a
// place files never map into carries no mapped term; and before the first walk the holding is unknown, never
// the footprint alone.
#[test]
fn host_memory_holds_the_files_this_process_maps() {
    let ram = |l: &ResourceLeaseLedger| l.accounts().into_iter().find(|account| account.place == ResourceKind::Ram).expect("test: RAM is a place");
    let mut l = ResourceLeaseLedger::new();
    l.set_capacity(ResourceKind::Ram, 64_000);
    assert!(l.set_physical_sample(ResourceKind::Ram, sample(55_000, 9_000, obs(1))));
    assert!(l.set_physical_sample(ResourceKind::Vram, sample(4_000, 1_000, obs(1))));
    let before = ram(&l);
    assert_eq!((before.mapped, before.unowned, before.external), (Some(Reading::Unavailable), None, External::Unavailable), "no walk yet: unknown");
    assert_eq!(vram(&l).mapped, None, "a discrete device has no mapped term");
    assert_eq!(vram(&l).unowned, Some(1_000), "and its account is unchanged");

    let file = |index: u64, resident: u64| continuum_host::process_usage::MappedFile { file: continuum_host::file_identity::FileIdentity { volume: 1, index }, resident };
    let (weights, hers) = (file(1, 20_000), file(2, 10_000));
    l.set_mapped(crate::resources::mapped::MappedReading { files: vec![weights, hers].into(), resident: 30_000, observed: obs(2) });
    let after = ram(&l);
    assert_eq!(after.mapped, Some(Reading::Measured(30_000)));
    assert_eq!(after.external, External::Measured(55_000 - 9_000 - 30_000), "external = physical - (ours + mapped)");
    assert_eq!(after.unowned, Some(39_000), "unowned = ours + mapped - placed");
    assert_eq!(after.unclaimed, vec![weights, hers], "no file is claimed: each is named with its bytes");

    l.set_mapped(crate::resources::mapped::MappedReading { files: vec![file(1, 1)].into(), resident: 1, observed: obs(1) });
    assert_eq!(ram(&l).mapped, Some(Reading::Measured(30_000)), "an older walk never replaces a newer one");

    // what this catches (step 1a-ii; MacBookPro 2026-12-09 21:55:13Z: placed 0 beside 2.91 GB mapped): a mapped file
    // charged to nobody, or to its holder by its length. A claim places what the walk measures resident of its file
    // and measures the same (no drift); unowned falls by exactly that; the unclaimed file stays named; a release
    // puts it back.
    l.claim_mapping(hers.file, "mind/her");
    let claimed = ram(&l);
    assert_eq!(claimed.unowned, Some(39_000 - 10_000), "unowned falls by her file's resident bytes");
    assert_eq!(claimed.unclaimed, vec![weights], "the weights, unclaimed, still named");
    let her = claimed.holders.iter().find(|holder| holder.consumer_id == "mind/her");
    assert_eq!(her.map(|her| (her.placed, her.measured.map(|m| m.bytes), her.drift)), Some((10_000, Some(10_000), Some(0))));
    assert_eq!(claimed.external, after.external, "reporting only: what admission reads is unchanged");
    l.release_mapping(hers.file);
    assert_eq!(ram(&l).unowned, Some(39_000), "released with her region");
}
