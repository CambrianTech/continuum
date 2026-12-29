//! The host memory of a lesson's workspace is leased for as long as that lesson is in flight, never for the seat's life
//! (Codex, the 5090, 2026-12-26 20:45Z: Kimi's and Sahar's workspaces pinned 23.71 GB of RAM against a ceiling of
//! 13.59 GB while one of them walked and no learning byte was resident for the other; the M5 the same hour: Benchy's
//! 1.53 GB and Aiko's 1.10 GB, both held).
//!
//! What a lesson takes of the host is its walk's gradient accumulator (the fork's `llama_walk_acc`, priced by her
//! context): allocated when her reply opens and freed with the walk, so a seat with no lesson in flight holds none
//! of it. Leased at Seat it stayed leased until Released, one accumulator a seat though one lesson walks at a time.
//! Here it is leased as a lesson is told and let go when the engine says that lesson is done with (learned, too
//! long, refused): each is said after its walk ended. A lesson told again (unchanged: it yielded to a turn) is the
//! same lesson and keeps its lease: let go at each yield, two seats short of memory traded it at every pause (the
//! M5, 2026-12-26 21:08Z: 7 asks in 45 s between lessons of 508k and 206k rows). A lesson whose effects are
//! uncertain keeps it with the seat's other guards until the engine proves its memory released (Codex on #6254).
//!
//! Short of host memory another lesson holds, the seat stays seated and its bucket asks the authority for it
//! (`reserve::hold_off`); the grant tells the lesson ([`OnEngine::lessons_freed`]), never a timer. Short of memory no
//! lesson here would free, the seat is let go and the same ask seats the bucket again when it is granted. The device rows stay leased with the seat and
//! elastic at lesson boundaries (`elastic`): the compute buffer keeps what it grew.
//!
//! The split is by memory class because a lesson's admission takes one guard a class (`LearningMemory::from_rows`).
//! On a node whose compute buffer is host memory, what that buffer grew stays resident between lessons while this
//! lease is let go: measured there by the authority's own attribution, not by this lease.

use std::sync::Arc;

use super::reserve::HeldOff;
use super::{free_now, BucketKey, EngineSeat, Lease, OnEngine, OnEngineError, TrainingTriggerState};
use crate::genome::learner::seat::{LeasedMemory, SeatRefusal};
use crate::inference::learning::{leased, LearnPort, MemoryRow, SeatId};
use crate::inference::training_admission::TrainingWait;
use crate::modules::training_trigger::seat_run::Heard;
use crate::resources::ResourceKind;

/// Whether `row` is leased with the lesson: host memory a lease covers.
fn with_lesson(row: &MemoryRow) -> bool {
    row.host && row.role.leases()
}

/// A priced workspace's rows apart: those leased with the seat, and those leased with each lesson.
pub(super) fn apart(workspace: &[MemoryRow]) -> (Vec<MemoryRow>, Vec<MemoryRow>) {
    workspace.iter().cloned().partition(|row| !with_lesson(row))
}

/// Whether `heard` says the lesson in flight is done with, its walk ended: its host memory is let go. One told again
/// ([`Heard::Again`]) is not: it goes on under the lease it has.
pub(super) fn settles(heard: &Heard) -> bool {
    matches!(heard, Heard::Learned { .. } | Heard::TooLong { .. } | Heard::StepRefused { .. })
}

/// Whether `held`'s workspace holds a lesson's host memory now: a lesson told again goes on under it.
fn holds_host(held: &EngineSeat) -> bool {
    held.run.workspace().is_some_and(|workspace| workspace.leases.iter().any(|(_, _, guard)| guard.kind() == Some(ResourceKind::Ram)))
}

/// `host` joins `workspace` for the lesson about to be told: its admission views both.
pub(super) fn hold(workspace: &mut LeasedMemory, host: Option<LeasedMemory>) {
    if let Some(LeasedMemory { rows, leases, held: _ }) = host {
        workspace.rows.extend(rows);
        workspace.leases.extend(leases);
    }
}

/// The lesson settled, or was never told: what [`hold`] put under it is let go.
pub(super) fn settle(held: &mut EngineSeat) {
    if let Some(workspace) = held.run.workspace_mut() {
        workspace.rows.retain(|row| !with_lesson(row));
        workspace.leases.retain(|(_, _, guard)| guard.kind() != Some(ResourceKind::Ram));
    }
}

/// What asking for a lesson's host memory came to.
pub(super) enum Host {
    /// Leased, or the lesson takes none.
    Held(Option<LeasedMemory>),
    /// The authority was asked for it: the grant tells the lesson.
    Waits,
}

impl OnEngine {
    /// The seats ready for a lesson whose bucket waited for host memory and was granted it, the grant taken into the
    /// bucket's reserve and its hold dropped: what a release wakes for a seat that stayed seated. A seat being let go
    /// is left to its Released ([`Self::covered`]).
    pub(super) fn lessons_freed(&self) -> Vec<(SeatId, BucketKey)> {
        let seats = self.seats.lock();
        let mut held = self.held_off.lock();
        let mut ready = Vec::new();
        for (seat, seated) in seats.iter().filter(|(_, seated)| seated.run.ready()) {
            if let Some(HeldOff::Asked { ticket, .. }) = held.get_mut(&seated.key) {
                if self.reserve_granted(&seated.key, ticket) {
                    ready.push((*seat, seated.key.clone()));
                }
            }
        }
        for (_, key) in &ready {
            held.remove(key);
        }
        ready
    }
}

impl TrainingTriggerState {
    /// Lease the host memory `seat`'s next lesson takes. Short of it, the bucket has asked the authority (`Self::lease`).
    /// The seat stays seated and waits only for what another lesson's lease holds and will let go. A need that free
    /// memory and those leases together would not cover (Kimi's 14.93 GB at one row against a 13.88 GB ceiling, the
    /// 5090, 2026-12-26) is refused here: its seat is let go with its device memory, the lesson stays in the journal,
    /// and the standing ask seats the bucket again when the authority can grant it. Never told unreserved: with
    /// physical RAM short the walk's own allocation fails (Codex and Cormac on 76685f0f0d).
    pub(super) fn lesson_host(&self, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey) -> Result<Host, OnEngineError> {
        let (rows, lessons_hold) = {
            let seats = self.on_engine.seats.lock();
            let rows = match seats.get(&seat) {
                Some(held) if !held.host.is_empty() && !holds_host(held) => held.host.clone(),
                _ => return Ok(Host::Held(None)), // it takes none, or the lesson told again still holds it
            };
            // what the lessons in flight hold; `None` past a byte count
            let in_flight = seats.values().filter(|other| holds_host(other));
            (rows, in_flight.map(|other| leased(&other.host, ResourceKind::Ram)).sum::<Option<u64>>())
        };
        let consumer = format!("learning:{}:{}:workspace", key.persona_id, key.trait_kind);
        let lease = || self.lease(port, key, Lease { consumer: &consumer, rows: &rows, whole: &rows });
        let short = |refused: &OnEngineError| matches!(refused, OnEngineError::Lease(SeatRefusal::AwaitingMemory(TrainingWait::Capacity { .. })));
        let leased_now = match lease() {
            // the ask was granted as it was made (memory freed between the refusal and the ask): leased from it now
            Err(refused) if short(&refused) && !self.on_engine.holds(key, port) => lease(),
            answered => answered,
        };
        let refused = match leased_now {
            Ok(leased_now) => {
                self.on_engine.release_reserve(key); // what is left of a grant goes back
                return Ok(Host::Held(Some(leased_now)));
            }
            Err(refused) => refused,
        };
        // what a seated wait could be given: free now, and what the lessons in flight let go when they land
        let free = free_now(&self.authority).kind(ResourceKind::Ram).map(|governed| governed.available);
        let covered = match (leased(&rows, ResourceKind::Ram), lessons_hold, free) {
            (Some(need), Some(held), Some(free)) => need <= free.saturating_add(held),
            _ => false, // RAM not governed, or sizes past a byte count: nothing says a release would cover it
        };
        let asked = matches!(self.on_engine.held_off.lock().get(key), Some(HeldOff::Asked { .. }));
        if short(&refused) && asked && covered {
            return Ok(Host::Waits);
        }
        Err(refused)
    }

    /// Tell `seat` its next lesson now that the host memory it waited for was granted.
    pub(super) async fn lesson_again(self: &Arc<Self>, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey) {
        let _gate = self.submit_gates.acquire(key).await;
        if let Err(why) = self.advance(port, seat, key).await {
            self.act_failed(port, seat, key, &why);
        }
    }
}
