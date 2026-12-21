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
    let g = requested(&mut r);
    assert_eq!(r.arriving(g), Ok(()));
    assert_eq!(r.arrived(g), Ok(()));
    r
}

// what this catches: a request taken as usable, or charged to the room before anything moves (Codex, 2026-12-21:
// "a request is demand, only confirmed completion makes a page usable")
#[test]
fn only_a_confirmed_arrival_is_usable_and_only_moving_bytes_are_charged() {
    let mut r = Residency::default();
    let g = requested(&mut r);
    assert!(!r.now().usable() && !r.now().charged(), "requested: wanted, nothing moving");
    assert_eq!(r.arriving(g), Ok(()));
    assert!(!r.now().usable() && r.now().charged(), "arriving: charged once, not readable");
    assert_eq!(r.arrived(g), Ok(()));
    assert!(r.now().usable() && r.now().charged());
}

// what this catches: a second bind of the same mind starting a second transfer of a page already wanted or moving
#[test]
fn repeated_demand_joins_the_generation_in_flight() {
    let mut r = Residency::default();
    let g = requested(&mut r);
    assert_eq!(r.demand(), Demanded::Joined(g));
    assert_eq!(r.arriving(g), Ok(()));
    assert_eq!(r.demand(), Demanded::Joined(g));
    assert_eq!(r.arrived(g), Ok(()));
    assert_eq!(r.demand(), Demanded::Resident, "a resident page needs nothing: her switch moves nothing");
}

// what this catches: demand during a release lost (she binds and the page is gone), or her bytes uncharged while the
// release is still moving them
#[test]
fn demand_during_a_release_stays_charged_and_re_requests_on_completion() {
    let mut r = resident();
    let leaving = r.releasing().expect("a resident page is released");
    assert_eq!(r.demand(), Demanded::Renewed(leaving));
    assert!(r.now().charged() && !r.now().usable());
    match r.released(leaving) {
        Ok(Gone::Requested(again)) => {
            assert!(again > leaving, "a new generation, so the release's completion cannot be mistaken for it");
            assert_eq!(r.now(), Residence::Requested(again));
        }
        other => panic!("wanted while leaving: requested anew, got {other:?}"),
    }
}

// what this catches: a refused release leaving the page counted as gone, so the room is over-granted
#[test]
fn a_refused_release_stays_resident() {
    let mut r = resident();
    let leaving = r.releasing().expect("a resident page is released");
    assert_eq!(r.kept(leaving), Ok(()));
    assert_eq!(r.now(), Residence::Resident);
}

// what this catches: an old transfer's completion overwriting a newer state (a release that landed after she was
// requested again, an arrival after a failure re-requested it)
#[test]
fn a_stale_completion_changes_nothing_and_is_owed_its_cleanup() {
    let mut r = resident();
    let leaving = r.releasing().expect("a resident page is released");
    assert_eq!(r.demand(), Demanded::Renewed(leaving));
    let again = match r.released(leaving) {
        Ok(Gone::Requested(again)) => again,
        other => panic!("{other:?}"),
    };
    assert_eq!(r.released(leaving), Err(Stale { generation: leaving }), "the same completion twice");
    assert_eq!(r.kept(leaving), Err(Stale { generation: leaving }));
    assert_eq!(r.now(), Residence::Requested(again));

    assert_eq!(r.arriving(again), Ok(()));
    let retry = r.failed(again).expect("the arrival in flight failed");
    assert_eq!(r.arrived(again), Err(Stale { generation: again }), "the failed transfer landing late");
    assert_eq!(r.now(), Residence::Requested(retry));
}

// what this catches: the pager moving a page nobody requested, or releasing one that is not in
#[test]
fn transitions_refuse_the_wrong_state() {
    let mut r = Residency::default();
    assert_eq!(r.releasing(), Err(Refused::NotResident(Residence::Unreached)));
    let g = requested(&mut r);
    assert_eq!(r.arriving(Generation(g.0 + 1)), Err(Refused::NotRequested(Residence::Requested(g))));
    assert_eq!(r.releasing(), Err(Refused::NotResident(Residence::Requested(g))));
}
