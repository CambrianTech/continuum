//! Room by priority (`ledger/elastic.rs`, `ledger/room.rs`): shrinks for a wait, offers when none waits, and floors
//! first. Each case is a measurement from a node, named in its comment.
use super::*;

const CORE: Owner = Owner(3);

/// A committed holding of `owner` of `amount` on the card.
fn hold(ledger: &mut Ledger<Tier, Bytes>, owner: Owner, amount: u64) -> ClaimId {
    let claim = granted(ledger.prepare(owner, FIRST, &[Need { place: Tier::Vram, amount: Bytes(amount) }]));
    assert!(claim.consume(Tier::Vram, Bytes(amount)));
    assert_eq!(ledger.commit(claim.id()), Ok(()));
    claim.id()
}

/// The 5090 at 15:41Z (Codex, MiB): weights fixed, KV and workspace elastic, the card all but full.
fn the_5090() -> (Ledger<Tier, Bytes>, ClaimId, ClaimId) {
    let mut ledger = Ledger::default();
    let held = (17_402 + 8_704 + 3_124) * MB;
    ledger.place(Tier::Vram, Bytes(32_607 * MB), Bytes(held + 400 * 1024), &mut Vec::new());
    hold(&mut ledger, CORE, 17_402 * MB);
    let kv = hold(&mut ledger, CORE, 8_704 * MB);
    let workspace = hold(&mut ledger, CORE, 3_124 * MB);
    assert_eq!(ledger.elastic(kv, Tier::Vram, Bytes(2_048 * MB), Bytes(2_048 * MB), 8), Ok(()));
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(1_024 * MB), Bytes(1_024 * MB), 6), Ok(()));
    (ledger, kv, workspace)
}

const SEAT: u64 = 12_058_624; // the 5090's asks, 13 of them in one window

// what this catches (Joel, 2026-11-26: "make room by priority"): a wait shrinking a holding that
// outranks it, or asking anything with no priority of its own. Below both elastic holdings, the seat
// waits for what frees by itself.
#[test]
fn a_wait_below_every_holding_or_with_no_priority_shrinks_no_one() {
    let (mut ledger, _, _) = the_5090();
    let Answer::Waiting { id, .. } = ledger.prepare(TRAINER, FIRST, &[Need { place: Tier::Vram, amount: Bytes(SEAT) }]) else { panic!("test: the seat waits") };
    let mut shrinks = Vec::new();
    ledger.shrinks(&mut shrinks);
    assert!(shrinks.is_empty(), "no priority: it asks nothing");
    assert_eq!(ledger.prioritize(id, 3), Ok(()));
    ledger.shrinks(&mut shrinks);
    assert!(shrinks.is_empty(), "below the KV and the workspace: it asks nothing of either");
}

// what this catches: a wait that outranks a holding still never granted (the 5090's 13 waits), or
// taking more than it lacks, or from a holding above it, or before the holder's release. Aged past the
// workspace, the seat asks the workspace alone for exactly what it lacks, and is granted only once the
// workspace has shrunk.
#[test]
fn a_wait_that_outranks_a_holding_shrinks_it_by_what_it_lacks_and_is_granted_after_the_release() {
    let (mut ledger, kv, workspace) = the_5090();
    let Answer::Waiting { id, short } = ledger.prepare(TRAINER, FIRST, &[Need { place: Tier::Vram, amount: Bytes(SEAT) }]) else { panic!("test: the seat waits") };
    let lacks = short[0].amount.0;
    assert_eq!(ledger.prioritize(id, 7), Ok(()));
    let mut shrinks = Vec::new();
    ledger.shrinks(&mut shrinks);
    assert_eq!(shrinks, vec![ShrinkTo { id: workspace, place: Tier::Vram, to: Bytes(3_124 * MB - lacks) }], "the workspace alone, by what the seat lacks; the KV outranks it");
    assert!(shrinks.iter().all(|shrink| shrink.id != kv));
    let mut granted_now = Vec::new();
    ledger.grant_waiting(&mut granted_now);
    assert!(granted_now.is_empty(), "a shrink asked is not room: nothing is granted before the release");
    assert_eq!(ledger.shrink(workspace, Tier::Vram, Bytes(lacks)), Ok(Bytes(3_124 * MB - lacks)), "the workspace released what it was asked, fenced");
    ledger.grant_waiting(&mut granted_now);
    assert_eq!(granted_now.iter().map(Claim::id).collect::<Vec<_>>(), vec![id], "then the seat is granted");
}

// what this catches (Joel, 2026-12-07: "Systems that only reduce usually trend to smallest"): a law that only
// ever shrinks. Room no wait needs is offered to the holdings below their want, the higher priority first,
// charged to each before it is offered (never more than is free); a wait on the place stops every offer; a
// grown holding is still asked back when a higher wait comes.
#[test]
fn room_no_wait_needs_grows_holdings_toward_their_want_and_a_wait_takes_it_back() {
    let (mut ledger, kv, workspace) = the_5090();
    let free = 400 * 1024;
    assert_eq!(ledger.elastic(kv, Tier::Vram, Bytes(2_048 * MB), Bytes(8_704 * MB + free), 8), Ok(()));
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(1_024 * MB), Bytes(3_124 * MB + free), 6), Ok(()));
    let mut grows = Vec::new();
    ledger.grows(&mut grows);
    assert_eq!(grows, vec![GrowTo { id: kv, place: Tier::Vram, to: Bytes(8_704 * MB + free) }], "the higher holding takes all the room");
    assert_eq!(ledger.free(Tier::Vram), Some(Bytes(0)), "charged before it is offered");
    ledger.grows(&mut grows);
    assert!(grows.is_empty(), "nothing left to offer");
    assert_eq!(ledger.shrink(kv, Tier::Vram, Bytes(free)), Ok(Bytes(8_704 * MB)), "it took none: the room goes back");
    let Answer::Waiting { id, .. } = ledger.prepare(TRAINER, FIRST, &[Need { place: Tier::Vram, amount: Bytes(SEAT) }]) else { panic!("test: the seat waits") };
    ledger.grows(&mut grows);
    assert!(grows.is_empty(), "a wait on the place comes first: no room is offered past it");
    assert_eq!(ledger.prioritize(id, 9), Ok(()));
    let mut shrinks = Vec::new();
    ledger.shrinks(&mut shrinks);
    assert!(shrinks.iter().any(|shrink| shrink.id == workspace), "the wait outranks both: it asks back what it lacks");
}

// what this catches: shrinking for a wait that could not fit even with every elastic holding at its
// floor, giving up room for nothing.
#[test]
fn a_wait_that_could_not_fit_even_at_every_floor_asks_no_one() {
    let (mut ledger, _, _) = the_5090();
    let Answer::Waiting { id, .. } = ledger.prepare(TRAINER, FIRST, &[Need { place: Tier::Vram, amount: Bytes(10_000 * MB) }]) else { panic!("test: it waits") };
    assert_eq!(ledger.prioritize(id, 9), Ok(()));
    let mut shrinks = Vec::new();
    ledger.shrinks(&mut shrinks);
    assert!(shrinks.is_empty());
}

// what this catches (the M5 on f14fa0611e, 2026-12-25 00:21-00:50Z, `continuum resources/board` at 00:46Z): the
// embedder's context leases refused at 0 available 450 times in 30 minutes, inside the floor its residency
// reserves, so recall judged no memory. A seat's workspace had taken the law's offer of 10,148,517,624 B (it
// runs on one row) while the host was at 39.8 GB; then minds' contexts became resident (61.3 GB) and the pool's
// budget fell under what was charged. The embedder takes, it never waits, so nothing asked the workspace back.
// Floors first: within what its floor lacks it is granted from what the workspace keeps past its own floor;
// an owner with no floor still has no room, and a holding that keeps all it holds gives none.
#[test]
fn a_floor_is_granted_from_what_an_elastic_holding_keeps_past_its_own() {
    const EMBED: Owner = Owner(4);
    const HOST: u64 = 68_719_476_736;
    let floor = 352_387_328; // embed.residency.reserved window_device_bytes: the context its residency reserves
    const WORKSPACE: u64 = 10_148_517_624; // resources.grow.offered, 00:20:41Z
    let mut ledger = Ledger::default();
    ledger.place(Tier::Vram, Bytes(55_662_788_608), Bytes(32_296_000_000), &mut Vec::new());
    ledger.place(Tier::Pinned, Bytes(HOST), Bytes(HOST - 39_797_000_000), &mut Vec::new()); // the host, 00:20:41Z
    ledger.back(Tier::Vram, Some(Tier::Pinned));
    ledger.floor(EMBED, Tier::Vram, Bytes(floor));
    let workspace = hold(&mut ledger, TRAINER, WORKSPACE);
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(2_428_455), Bytes(WORKSPACE), 3), Ok(()));
    ledger.place(Tier::Pinned, Bytes(HOST), Bytes(HOST - 61_282_000_000), &mut Vec::new()); // and at 00:46Z
    assert_eq!(ledger.free(Tier::Vram), Some(Bytes(0)), "the pool's budget fell under what the workspace was charged");
    assert_eq!(ledger.room_for(SERVING, Tier::Vram), Some(Bytes(0)), "an owner with no floor has no room");
    assert_eq!(ledger.room_for(EMBED, Tier::Vram), Some(Bytes(floor)), "its floor, from what the workspace keeps past its one row");
    let context = Need { place: Tier::Vram, amount: Bytes(83_256_000) }; // embed.vram.refused requested
    let Ok(leased) = ledger.take(EMBED, FIRST, &[context]) else { panic!("test: a context inside its floor is taken") };
    assert!(leased.consume(Tier::Vram, context.amount));
    assert_eq!(ledger.commit(leased.id()), Ok(()));
    assert_eq!(ledger.room_for(EMBED, Tier::Vram), Some(Bytes(floor - 83_256_000)), "what its floor still lacks, never more");
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(WORKSPACE), Bytes(WORKSPACE), u8::MAX), Ok(()));
    assert_eq!(ledger.room_for(EMBED, Tier::Vram), Some(Bytes(0)), "a holding that keeps all it holds gives none: no room is invented");
}

// what this catches (Cormac's review of #6568, 2026-12-25: two mutations of the floors-first rule passed every
// test): the reach granted past another owner's unfilled floor (`reach` not net of `owed` read 30 for each of two
// floors where the workspace at its own floor leaves 40 for both), and a card with no pool, the 5090's shape,
// where the holding is on the place itself (`past_floors` counting only places that draw on a pool read 0).
#[test]
fn a_floor_granted_on_a_card_with_no_pool_still_leaves_another_owners_floor() {
    const EMBED: Owner = Owner(4);
    const LIVE: Owner = Owner(5);
    let mut ledger = Ledger::default();
    ledger.place(Tier::Vram, Bytes(100), Bytes(100), &mut Vec::new());
    ledger.floor(EMBED, Tier::Vram, Bytes(30));
    ledger.floor(LIVE, Tier::Vram, Bytes(30));
    let workspace = hold(&mut ledger, TRAINER, 40);
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(10), Bytes(40), 3), Ok(()));
    ledger.place(Tier::Vram, Bytes(100), Bytes(50), &mut Vec::new()); // memory outside the ledger became resident
    assert_eq!(ledger.room_for(EMBED, Tier::Vram), Some(Bytes(10)), "40 within reach with the workspace at its floor, less the 30 the other floor lacks");
    assert_eq!(ledger.room_for(LIVE, Tier::Vram), Some(Bytes(10)), "and the same for the other owner");
    assert_eq!(ledger.room_for(SERVING, Tier::Vram), Some(Bytes(0)), "an owner with no floor has no room");
}

// what this catches (Cormac's review of #6568, measured on a card of 200): an owner's own elastic holding read as
// room for its own floor. Shrinking it to repay leaves that floor as unfilled as before (it read 10), and named as
// freed it was counted as given back and as still there (it read 30 where nothing is left to take from).
#[test]
fn an_owners_own_elastic_holding_is_no_room_for_its_own_floor() {
    let mut ledger = Ledger::default();
    ledger.place(Tier::Vram, Bytes(200), Bytes(200), &mut Vec::new());
    ledger.floor(TRAINER, Tier::Vram, Bytes(80));
    let own = hold(&mut ledger, TRAINER, 50);
    hold(&mut ledger, SERVING, 100);
    assert_eq!(ledger.elastic(own, Tier::Vram, Bytes(10), Bytes(50), 3), Ok(()));
    ledger.place(Tier::Vram, Bytes(200), Bytes(120), &mut Vec::new());
    assert_eq!(ledger.room_for(TRAINER, Tier::Vram), Some(Bytes(0)), "over its budget with only its own holding to ask");
    ledger.place(Tier::Vram, Bytes(200), Bytes(100), &mut Vec::new());
    assert_eq!(ledger.room_if(TRAINER, Tier::Vram, &[(Tier::Vram, Bytes(50))]), Some(Bytes(0)), "given back, it is not also still there");
}

// what this catches (the M5 on ba9b6b1b88, 2026-12-25 01:31:14Z, `resources.grow.offered`): a seat's workspace
// offered 32,259,458,976 B, all of VRAM's own account, 56 s after it measured a need of 6,727,356,800 B, on a host
// with 8,257,634,304 B not resident (`continuum resources/board`, 01:39Z) and the embedder's floor unfilled. VRAM
// then read 0 available for every taker; in the 12 minutes after, minds swapped 2,804 times against 540 in the 12
// before (`continuum vitals/compare`). An offer is a grant: never past the pool the place draws on, never into a
// floor, and never ahead of a wait on that physical memory.
#[test]
fn an_offer_of_room_stays_within_the_pool_and_out_of_every_floor() {
    const EMBED: Owner = Owner(4);
    const HOST: u64 = 68_719_476_736;
    let (resident, floor) = (60_461_842_432, 352_387_328); // the board's physicalUsedBytes; embed.residency.reserved
    let mut ledger = Ledger::default();
    ledger.place(Tier::Vram, Bytes(55_662_788_608), Bytes(32_275_843_008), &mut Vec::new());
    ledger.place(Tier::Pinned, Bytes(HOST), Bytes(HOST - resident), &mut Vec::new());
    ledger.back(Tier::Vram, Some(Tier::Pinned));
    ledger.floor(EMBED, Tier::Vram, Bytes(floor));
    let workspace = hold(&mut ledger, TRAINER, 1_377_545_824); // learning.seat.measured workspace_held
    assert_eq!(ledger.elastic(workspace, Tier::Vram, Bytes(2_428_455), Bytes(55_662_788_608), 3), Ok(()));
    let Answer::Waiting { id, .. } = ledger.prepare(SERVING, FIRST, &[Need { place: Tier::Pinned, amount: Bytes(HOST) }]) else { panic!("test: the host's wait") };
    let mut grows = Vec::new();
    ledger.grows(&mut grows);
    assert!(grows.is_empty(), "a wait on the memory the place draws on comes first");
    assert_eq!(ledger.unwind(id), Ok(()));
    ledger.grows(&mut grows);
    let within = HOST - resident - floor; // 7,905,246,976 B, where VRAM's own account read 32 GB
    assert_eq!(grows, vec![GrowTo { id: workspace, place: Tier::Vram, to: Bytes(within) }], "what the host has, less the floor");
    assert_eq!(ledger.room_for(EMBED, Tier::Vram), Some(Bytes(floor)), "and the floor is still its owner's");
}
