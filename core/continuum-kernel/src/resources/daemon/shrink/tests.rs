//! A holder's completion of a deferred shrink: the fence ends with the bytes measured still resident, applied once
//! against the ask still standing (Codex on the cheap learning yield, 2026-12-08).

use std::sync::Arc;
use std::time::Duration;

use super::super::tests::{req, vram_free, Answering};
use crate::resources::{Ask, DaemonConfig, GovernorConfig, LeaseGuard, ResourceDaemon, ResourceKind};
use crate::resources::capacity::MockCapacitySource;
use crate::resources::consumer::{ReclaimOutcome, ReclaimStatus};
use crate::resources::lease::ReclaimPolicy;
use crate::resources::{AskTicket, Completed, Elastic, ShrinkDue};

/// A daemon of 1,000 VRAM bytes; an optimizer lease of 600 its holder answers Deferred; a turn of 700 outranking it.
/// Its want is its floor, so no room is offered back to it. Returns the daemon, the lease, the turn and the one shrink the law asked (600 to 300).
fn deferred() -> (Arc<ResourceDaemon>, LeaseGuard, AskTicket, ShrinkDue) {
    let src = Arc::new(MockCapacitySource::new(ResourceKind::Vram, 1_000));
    let config = DaemonConfig { tick_interval: Duration::from_secs(3600), min_reclaim_budget: Duration::from_millis(100), governor: GovernorConfig { min_dwell_ms: 0, graceful_grace_ms: 50 } };
    let daemon = ResourceDaemon::start(vec![src], vec![], config);
    let optimizer = daemon.acquire_guarded(&req("learning:her", 600, u64::MAX, ReclaimPolicy::Graceful)).expect("test: the optimizer fits");
    let holder = Arc::new(Answering { asked: std::sync::Mutex::new(Vec::new()), answer: ReclaimOutcome { freed_bytes: 0, status: ReclaimStatus::Deferred, detail: None } });
    daemon.hold_elastic(&optimizer, Elastic { floor: 0, want: 0, priority: 10 }, holder.clone()).expect("test: elastic");
    let Ok(Ask::Waiting { ticket: turn, .. }) = daemon.ask(&req("serving", 700, u64::MAX, ReclaimPolicy::Pinned)) else { panic!("test: the turn waits") };
    turn.prioritize(200);
    daemon.deliver_resizes();
    let asked = holder.asked.lock().expect("test: the holder's log").clone(); // expect: the test's own lock
    assert_eq!(asked.len(), 1, "the law asked once");
    let due = asked.into_iter().next().expect("test: asked once");
    (daemon, optimizer, turn, due)
}

// what this catches: a fence that ends with nothing to settle against (the lease kept every byte until released
// whole, so a demoted optimizer yields nothing), or a repeated completion freeing twice. Completed at its measured
// resident bytes, the lease shrinks to them and the turn is granted; the same completion again is Outdated.
#[tokio::test]
async fn a_completed_shrink_settles_at_its_resident_bytes_once() {
    let (daemon, mut optimizer, mut turn, due) = deferred();
    assert_eq!((due.held, due.to), (600, 300));
    assert!(turn.granted().is_none(), "deferred: nothing given back yet");
    assert_eq!(optimizer.complete_shrink(&due, 250).expect("test: standing"), Completed::Settled { remaining: 250 });
    assert_eq!(optimizer.bytes(), 250, "the lease holds what is still resident");
    let _granted = turn.granted().expect("test: the turn is granted from what the fence freed");
    assert_eq!(optimizer.complete_shrink(&due, 0).expect("test: still held"), Completed::Outdated, "answered already: nothing freed twice");
    assert_eq!(optimizer.bytes(), 250);
    drop(daemon);
}

// what this catches: a holder paged out to nothing that keeps a claim for zero bytes, or a guard that then releases
// a lease already gone. Settled at zero the lease is released as a release is, and its guard lets nothing go twice.
#[tokio::test]
async fn a_shrink_completed_at_nothing_releases_the_lease() {
    let (daemon, mut optimizer, mut turn, due) = deferred();
    assert_eq!(optimizer.complete_shrink(&due, 0).expect("test: standing"), Completed::Released);
    let _granted = turn.granted().expect("test: the turn is granted");
    drop(optimizer);
    assert_eq!(vram_free(&daemon), Some(300), "the turn's 700 held, the optimizer's 600 back whole");
}

// what this catches (Codex): a late completion landing after the lease was declared anew (its holder asked to grow
// again) and shrinking the regrown lease. The ask it answered no longer stands: Outdated, nothing changed.
#[tokio::test]
async fn a_completion_after_the_lease_was_declared_anew_is_outdated() {
    let (daemon, mut optimizer, _turn, due) = deferred();
    let holder = Arc::new(Answering { asked: std::sync::Mutex::new(Vec::new()), answer: ReclaimOutcome { freed_bytes: 0, status: ReclaimStatus::Refused, detail: None } });
    daemon.hold_elastic(&optimizer, Elastic { floor: 600, want: 600, priority: 10 }, holder).expect("test: declared anew");
    assert_eq!(optimizer.complete_shrink(&due, 0).expect("test: held"), Completed::Outdated);
    assert_eq!(optimizer.bytes(), 600, "the regrown lease keeps what it holds");
}

// what this catches: a fence that freed nothing reported as a shrink, holding the wait forever on bytes the lease
// still holds. It is kept, declared fixed as a refusal is, so the gap is asked of the elastic leases left.
#[tokio::test]
async fn a_shrink_whose_fence_freed_nothing_is_kept() {
    let (_daemon, mut optimizer, mut turn, due) = deferred();
    assert_eq!(optimizer.complete_shrink(&due, 600).expect("test: standing"), Completed::Kept);
    assert_eq!(optimizer.bytes(), 600);
    assert!(turn.granted().is_none());
}
