//! A seat's workspace lease, elastic both ways (Joel, 2026-12-08: "The memory ebbs and flows everywhere to accommodate
//! many different kinds of asks. So it isn't static on the way up or down, otherwise it'll trend towards too small or
//! too big. Goldilocks zone ideally"). Its floor is one row's measured cost and its want the whole lesson's, declared
//! again at every lesson boundary from measurement, never left at what one offer took. The governor asks it back (a
//! shrink, deferred to the next lesson, whose tile is sized within it) or offers it room (taken at once: the next tile
//! grows). Codex's sign-off (12-08 17:17Z): redeclare through `hold_elastic` with the same guard and holder, complete a
//! deferred shrink first with the bytes resident, and never under a holder lock (delivery re-enters the holder).

use std::num::NonZeroU32;
use std::sync::Arc;

use crate::genome::learner::seat::LeasedMemory;
use crate::resources::{Elastic, GrowDue, Grown, Holder, LeaseGuard, ReclaimOutcome, ReclaimStatus, ResourceDaemon, ResourceKind, ShrinkDue};

/// The holder of one seat's elastic workspace lease: answers the governor at once, never waits.
#[derive(Default)]
pub(super) struct LessonLease {
    /// The newest shrink asked and not yet settled: the next lesson is sized within it.
    asked: parking_lot::Mutex<Option<ShrinkDue>>,
}

impl Holder for LessonLease {
    /// Deferred to the next lesson boundary: the lesson in flight keeps what it holds. A newer ask replaces an older one
    /// (the governor's issue counter settles only the newest).
    fn shrink(&self, due: &ShrinkDue) -> ReclaimOutcome {
        *self.asked.lock() = Some(due.clone());
        ReclaimOutcome { freed_bytes: 0, status: ReclaimStatus::Deferred, detail: Some("her next lesson's tile is sized within it".into()) }
    }

    /// Taken whole: the room is already charged to the lease, and her next tile grows into it.
    fn grow(&self, due: &GrowDue) -> Grown {
        Grown { now: due.to }
    }
}

impl LessonLease {
    /// The bytes her next lesson's tile is sized within: what a standing shrink asks for, otherwise all the lease holds.
    pub(super) fn within(&self, guard: &LeaseGuard) -> u64 {
        let held = guard.bytes();
        self.asked.lock().as_ref().map_or(held, |due| due.to.min(held))
    }
}

/// The device guard of a seat's workspace lease: the one that varies. `None` when the workspace grew nothing on the
/// device (it fits in what serving's buffer holds) and nothing was leased.
pub(super) fn device_guard(leased: &mut LeasedMemory) -> Option<&mut LeaseGuard> {
    leased.leases.iter_mut().map(|(_, _, guard)| guard).find(|guard| guard.kind() == Some(ResourceKind::Vram))
}

/// At a lesson boundary: settle a shrink the coming lesson honours (resident at what it is sized within), then declare
/// the lease's floor, want and priority anew. The floor is one row at the measured tile's cost per row, the want her
/// whole reply at it (only her reply's rows learn: wanting the whole lesson, her context included, grew one seat's
/// workspace to 24.8 GB on the M5 12-08 17:58:52Z), the priority the bucket's pending rows (lower gives back first and grows last; below the
/// fixed holding's top rank).
pub(super) fn declare(daemon: &ResourceDaemon, holder: &Arc<LessonLease>, guard: &mut LeaseGuard, measured: (NonZeroU32, u64), whole: NonZeroU32, pending: usize) {
    let (tile, bytes) = measured;
    if bytes == 0 {
        return; // the tile grew nothing: there is nothing for the lease to vary
    }
    let asked = holder.asked.lock().take(); // taken out: the holder lock is released before the governor runs
    if let Some(due) = asked {
        // settled at what is resident, never at the target asked: the shared compute buffer only grows (ggml's allocator
        // keeps its high-water mark), so nothing is given back until the engine measures and releases what learning
        // grew it by (Codex on 33adf7dfe4). Settled at what the lease holds, the governor asks the rest of the gap of
        // the other elastic leases.
        let resident = guard.bytes();
        let settled = guard.complete_shrink(&due, resident);
        continuum_base::probe!(class = "learning.lease.kept", lease = %due.lease_id, held = due.held, to = due.to, resident, settled = ?settled,
            "the governor asked her workspace back; what it grew stays resident in the shared buffer until the engine releases it");
    }
    let per_row = bytes.div_ceil(u64::from(tile.get()));
    let elastic = Elastic { floor: per_row, want: per_row.saturating_mul(u64::from(whole.get())), priority: u8::try_from(pending).map_or(u8::MAX - 1, |rank| rank.min(u8::MAX - 1)) };
    let as_holder: Arc<dyn Holder> = holder.clone();
    if let Err(gone) = daemon.hold_elastic(guard, elastic, as_holder) {
        continuum_base::probe!(class = "learning.lease.undeclared", error = ?gone, "her workspace lease could not be declared elastic: it holds what it holds");
    }
}

/// At `held`'s lesson boundary: its workspace lease declared anew, and the bytes the coming lesson's tile is sized
/// within (all the measured tile took when nothing varies: the tile stays as measured).
pub(super) fn at_boundary(daemon: &ResourceDaemon, held: &mut super::EngineSeat, pending: usize) -> u64 {
    let (Some(measured), Some(whole)) = (held.run.measured_tile(), held.run.reply()) else { return 0 };
    let Some(guard) = held.run.workspace_mut().and_then(device_guard) else { return measured.1 };
    declare(daemon, &held.lease, guard, measured, whole, pending);
    held.lease.within(guard)
}

#[cfg(test)]
mod tests {
    use super::super::super::seat_run::tile_within;
    use std::num::NonZeroU32;

    // what this catches (Joel 12-08, "Goldilocks"): a lesson's tile follows what her lease holds both ways, never
    // past it, at least one row, and a tile that grew nothing stays as measured.
    #[test]
    fn a_tile_follows_the_bytes_held_both_ways() {
        let rows = |n| NonZeroU32::new(n).expect("test: nonzero");
        assert_eq!(tile_within(rows(64), 64 << 20, 32 << 20), rows(32), "half the bytes, half the rows");
        assert_eq!(tile_within(rows(64), 64 << 20, 256 << 20), rows(256), "room offered: the tile grows past what was measured");
        assert_eq!(tile_within(rows(64), 64 << 20, 1), rows(1), "less than a row: one row");
        assert_eq!(tile_within(rows(64), 0, 1), rows(64), "a tile that grew nothing stays as measured");
    }

    // what this catches (Codex's gate on the elastic lease, 12-08 17:17Z): a lease that only shrinks trends to its
    // floor, one that only grows to its want. Through the governor: room offered grows it to its want; a turn that
    // outranks it asks it back, deferred to the boundary and settled there at what the next tile is held to; the room
    // that returns is offered again at the next boundary, part of it while another holds the rest, then the rest; a
    // repeated completion of a settled shrink frees nothing twice.
    #[tokio::test]
    async fn her_lease_shrinks_and_grows_back_at_lesson_boundaries() {
        use super::{declare, LessonLease};
        use crate::resources::{Ask, Completed, DaemonConfig, LeaseRequest, MockCapacitySource, ReclaimPolicy, ResourceDaemon, ResourceKind};
        use std::sync::Arc;
        let daemon = ResourceDaemon::start(vec![Arc::new(MockCapacitySource::new(ResourceKind::Vram, 1_000))], vec![], DaemonConfig::default());
        let req = |consumer: &str, bytes, policy| LeaseRequest { consumer_id: consumer.into(), kind: ResourceKind::Vram, bytes, ttl_ms: u64::MAX, reclaim_policy: policy };
        let mut guard = daemon.acquire_guarded(&req("learning:her:workspace", 400, ReclaimPolicy::Graceful)).expect("test: her workspace fits");
        let holder = Arc::new(LessonLease::default());
        let measured = (NonZeroU32::new(4).expect("test: nonzero"), 400); // 100 bytes a row
        let whole = NonZeroU32::new(10).expect("test: nonzero"); // want: 1,000

        declare(&daemon, &holder, &mut guard, measured, whole, 1);
        assert_eq!(guard.bytes(), 1_000, "room no one waits for is offered: she grows to her want");
        assert_eq!(tile_within(measured.0, measured.1, holder.within(&guard)), NonZeroU32::new(10).expect("test: nonzero"), "her next tile is the whole lesson");

        let Ok(Ask::Waiting { ticket: mut turn, .. }) = daemon.ask(&req("serving", 700, ReclaimPolicy::Pinned)) else { panic!("test: the turn waits") };
        turn.prioritize(200);
        assert_eq!(holder.within(&guard), 300, "asked back: her next lesson is sized within what the turn leaves");
        assert_eq!(guard.bytes(), 1_000, "deferred: the lesson in flight keeps what it holds");
        let asked = holder.asked.lock().clone().expect("test: the law asked");

        declare(&daemon, &holder, &mut guard, measured, whole, 1);
        assert_eq!(guard.bytes(), 1_000, "settled at what is resident, never claimed freed at the target asked");
        assert!(turn.granted().is_none(), "nothing was given back: the turn still waits for real room");
        assert_eq!(guard.complete_shrink(&asked, 0).expect("test: held"), Completed::Outdated, "a repeat frees nothing twice");
        assert_eq!(guard.bytes(), 1_000);
    }

    // what this catches (Codex on 33adf7dfe4; the M5 12-08 17:58:52Z, one seat's workspace grown to 24.8 GB): a want
    // priced over the whole lesson, her context included, when only her reply's rows learn. A long context with a short
    // reply wants the reply at its cost per row.
    #[tokio::test]
    async fn a_long_context_with_a_short_reply_wants_only_the_reply() {
        use super::{declare, LessonLease};
        use crate::resources::{DaemonConfig, LeaseRequest, MockCapacitySource, ReclaimPolicy, ResourceDaemon, ResourceKind};
        use std::sync::Arc;
        let daemon = ResourceDaemon::start(vec![Arc::new(MockCapacitySource::new(ResourceKind::Vram, 1 << 30))], vec![], DaemonConfig::default());
        let mut guard = daemon
            .acquire_guarded(&LeaseRequest { consumer_id: "learning:her:workspace".into(), kind: ResourceKind::Vram, bytes: 100, ttl_ms: u64::MAX, reclaim_policy: ReclaimPolicy::Graceful })
            .expect("test: her workspace fits");
        let holder = Arc::new(LessonLease::default());
        // one row measured at 100 bytes; her reply is 3 rows, read after a 165,255-row context
        declare(&daemon, &holder, &mut guard, (NonZeroU32::MIN, 100), NonZeroU32::new(3).expect("test: nonzero"), 1);
        assert_eq!(guard.bytes(), 300, "her reply's three rows, never her context's");
    }
}
