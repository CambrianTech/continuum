#![cfg(test)]

use super::*;

fn requested(r: &mut Residency) -> Generation {
    match r.demand() {
        Demanded::Requested(generation) => generation,
        other => panic!("a block not wanted is requested anew, got {other:?}"),
    }
}

fn resident() -> Residency {
    let mut r = Residency::default();
    requested(&mut r);
    let t = r.arriving().expect("requested: it begins arriving");
    assert_eq!(r.arrived(t), Ok(()));
    r
}

// what this catches: a request taken as usable, or charged to the room before anything moves (Codex, 2026-12-21:
// "a request is demand, only confirmed completion makes a page usable")
#[test]
fn only_a_confirmed_arrival_is_usable_and_only_moving_bytes_are_charged() {
    let mut r = Residency::default();
    let g = requested(&mut r);
    assert!(!r.now().usable() && !r.now().charged(), "requested: wanted, nothing moving");
    let t = r.arriving().expect("requested: it begins arriving");
    assert_eq!(t.generation(), g);
    assert!(!r.now().usable() && r.now().charged(), "arriving: charged once, not readable");
    assert_eq!(r.arrived(t), Ok(()));
    assert!(r.now().usable() && r.now().charged());
}

// what this catches: a second bind of the same mind starting a second transfer of a page already wanted or moving
#[test]
fn repeated_demand_joins_the_generation_in_flight() {
    let mut r = Residency::default();
    let g = requested(&mut r);
    assert_eq!(r.demand(), Demanded::Joined(g));
    let t = r.arriving().expect("requested: it begins arriving");
    assert_eq!(r.demand(), Demanded::Joined(g));
    assert_eq!(r.arriving(), Err(Refused::NotRequested(Residence::Arriving(g))), "no second transfer in");
    assert_eq!(r.arrived(t), Ok(()));
    assert_eq!(r.demand(), Demanded::Resident, "a resident page needs nothing: her switch moves nothing");
}

// what this catches: demand during a release lost (she binds and the page is gone), or her bytes uncharged while the
// release is still moving them
#[test]
fn demand_during_a_release_stays_charged_and_re_requests_on_completion() {
    let mut r = resident();
    let leaving = r.releasing().expect("a resident page is released");
    let g = leaving.generation();
    assert_eq!(r.demand(), Demanded::Renewed(g));
    assert!(r.now().charged() && !r.now().usable());
    match r.released(leaving) {
        Ok(Gone::Requested(again)) => {
            assert!(again > g, "a new generation for the new demand");
            assert_eq!(r.now(), Residence::Requested(again));
        }
        other => panic!("wanted while leaving: requested anew, got {other:?}"),
    }
}

// what this catches: a refused release leaving the page counted as gone, so the room is over-granted; and a failed
// arrival dropping the demand that asked for it
#[test]
fn a_refused_release_stays_resident_and_a_failed_arrival_is_requested_again() {
    let mut r = resident();
    let leaving = r.releasing().expect("a resident page is released");
    assert_eq!(r.kept(leaving), Ok(()));
    assert_eq!(r.now(), Residence::Resident);

    let mut r = Residency::default();
    let g = requested(&mut r);
    let t = r.arriving().expect("requested: it begins arriving");
    let again = r.failed(t).expect("its own transfer");
    assert!(again > g);
    assert_eq!(r.now(), Residence::Requested(again));
}

// what this catches (Codex on 3e179e7070): generations are per block, so page A's first transfer could complete page
// B's first; the token is bound to the block that issued it, refused elsewhere with nothing changed, and still
// completes where it belongs
#[test]
fn a_transfer_completes_only_the_block_that_issued_it() {
    let (mut a, mut b) = (Residency::default(), Residency::default());
    let (ga, gb) = (requested(&mut a), requested(&mut b));
    assert_eq!(ga, gb, "both pages' first generation: the number alone cannot tell them apart");
    let (ta, tb) = (a.arriving().expect("a arrives"), b.arriving().expect("b arrives"));
    let Err(Foreign(ta)) = b.arrived(ta) else { panic!("a's transfer completed b") };
    assert_eq!(b.now(), Residence::Arriving(gb), "b unchanged by a's completion");
    assert_eq!(a.arrived(ta), Ok(()));
    assert_eq!(b.arrived(tb), Ok(()));
    assert!(a.now().usable() && b.now().usable());
}

// what this catches (Codex on 3e179e7070): a page recreated (a restart, a remap) taking a completion meant for the one
// it replaced
#[test]
fn a_recreated_block_refuses_its_predecessors_transfer() {
    let mut old = Residency::default();
    requested(&mut old);
    let t = old.arriving().expect("it arrives");
    drop(old);
    let mut recreated = Residency::default();
    requested(&mut recreated);
    let Err(Foreign(_owed)) = recreated.arrived(t) else { panic!("a dropped block's transfer completed its successor") };
    assert!(!recreated.now().usable() && !recreated.now().charged());
}
