//! The lane on the Core (THE-LANE-ON-SAGE.md): which turn takes the next step, decided at every step
//! by a lane algorithm created by name from `continuum_sage::decide::cases::lane::algorithms` (the
//! scheduler's configuration names it), over the lane's history, which this driver feeds as the
//! executor: every switch, step, turn end, reuse and residency it measures. The envelope steps any
//! mind past her wait bound, whatever the algorithm prefers. It replaces `frame.rs`'s whole-turn rule
//! (the M5, 2026-11-25 17:02Z: Benchy 38 asked, 0 completed, four minds on one Core).
//! hot-path: the lane decides at every Core step.

use std::path::Path;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::cases::chunk;
use continuum_sage::decide::cases::lane::{self, Mind, SLOTS};
use continuum_sage::decide::cases::lane_core::{Closed, LaneCore};
use continuum_sage::decide::cases::lane_history::Observation;
use continuum_sage::decide::{Decider, Measured, Unknown};
use continuum_saved_state::{OwnedFile, Rebuildable, Retention, SavedState, Store};

use super::{Driver, Phase, Turn};

/// What the lane's algorithm learned, kept across restarts through the one saved-state contract
/// (SAVED-STATE.md): its own bytes, valid only for the algorithm and the served model that wrote them,
/// so what it learned belongs to that model's class. Rebuildable: a
/// node with nothing saved, or another algorithm's or model's state, starts unlearned (the algorithm seeds
/// itself from its first measurements) and learns again.
pub(super) struct LearnedLane;

/// The facts a learned state holds under: the algorithm that learned it, on which model.
#[derive(serde::Serialize)]
pub(super) struct LaneContract {
    algorithm: &'static str,
    model: String,
}

impl SavedState for LearnedLane {
    const KIND: &'static str = "lane-learned";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one per model this node has served" };
    /// The served model's class: a v5 uuid of its name, so each model keeps what was learned on it.
    type Key = uuid::Uuid;
    type Contract = LaneContract;
    type Value = Vec<u8>;
    type Medium = OwnedFile;
}

impl Rebuildable for LearnedLane {}

/// The lane's state, owned by the driver: the lane's decision path (`LaneCore`, the one owner the replays drive too),
/// and the map from what it decided to this driver's turns.
pub(super) struct Lanes {
    core: LaneCore<PersonaId>,
    /// Ready slot `i` is turn `slots[i]`; the running mind's turn is `running`.
    slots: Vec<usize>,
    running: Option<usize>,
    /// The turns of the batch the lane picked last, the running mind's first: refilled in place, never allocated a pick.
    pub(super) batch: Vec<usize>,
    /// How many tokens the step just picked may move. Never more than the engine's batch, a `usize`.
    tokens: usize,
    /// The lane's clock: every time it reads is a `Duration` since this.
    origin: Instant,
    /// Where what the algorithm learned is kept, once the node's home is known, and under what.
    learned: Option<(Store<LearnedLane>, uuid::Uuid, LaneContract)>,
    algorithm: &'static str,
}

impl Lanes {
    /// The lane running the algorithm registered as `algorithm`; refused when no such one exists.
    pub(super) fn new(algorithm: &'static str, capture: &super::super::lane_capture::LaneCapture) -> Result<Self, Unknown> {
        let policy = lane::algorithms::<PersonaId>()?.create(algorithm)?;
        let decider = match capture.sinks() {
            Some(sinks) => Decider::new(policy, lane::DECISIONS).capturing(&sinks.lane),
            None => Decider::new(policy, lane::DECISIONS),
        }; // cold: the lane is built once, with the driver
        let sizing = match capture.sinks() {
            Some(sinks) => Decider::new(chunk::algorithms()?.create(chunk::RACE)?, chunk::DECISIONS).capturing(&sinks.chunk),
            None => Decider::new(chunk::algorithms()?.create(chunk::RACE)?, chunk::DECISIONS),
        }; // cold: the lane is built once, with the driver
        Ok(Self {
            core: LaneCore::new(decider, sizing),
            slots: Vec::with_capacity(SLOTS), // cold: built once; refilled in place
            batch: Vec::with_capacity(SLOTS + 1), // cold: built once; refilled in place
            running: None,
            tokens: 1,
            origin: Instant::now(),
            learned: None,
            algorithm,
        })
    }

    /// Resume what the algorithm learned on this node for `model`, kept in `home`. Nothing saved, or
    /// another algorithm's or model's state, starts unlearned (the store has probed what it
    /// found); bytes the algorithm refuses are probed and it starts there too.
    pub(super) fn resume(&mut self, home: &Path, model: &str) {
        let store = Store::<LearnedLane>::at(home.join(LearnedLane::KIND)); // cold: once, at start
        let class = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, model.as_bytes());
        let contract = LaneContract { algorithm: self.algorithm, model: model.to_owned() }; // cold: once, at start
        let saved = store.load_rebuildable(&class, &contract);
        if let Err(refused) = self.core.decider_mut().load(&saved) {
            continuum_base::probe!(class = "persona.lane.learned_refused", algorithm = self.algorithm, refused = ?refused, "the lane's saved state was refused; it learns again from its start");
        }
        self.learned = Some((store, class, contract));
    }

    /// Keep what the algorithm has learned, at the stop. A failed save is probed by the store and the
    /// next stop saves afresh.
    pub(super) fn save(&self) {
        let Some((store, class, contract)) = &self.learned else { return };
        let mut state = Vec::new(); // cold: once, at the stop
        self.core.decider().save(&mut state);
        store.save_rebuildable(class, contract, &state);
    }

    /// How many tokens the step the lane just picked may move.
    /// A learning job may run now (the background class is owed and the queue has room for one).
    pub(super) fn learning_owed(&self) -> bool {
        self.core.learning_owed()
    }

    /// A learning job ran for `took`: the background class's service, and its measured cost a job.
    pub(super) fn learned(&mut self, took: Duration) {
        self.core.learned(took);
    }

    /// A batch is as wide as the streams the Core's context binds at once.
    pub(super) fn batch_up_to(&mut self, streams: std::num::NonZeroU32) {
        self.core.batch_up_to(streams);
    }

    pub(super) fn step_tokens(&self) -> usize {
        self.tokens
    }

    /// What the driver measured, as the lane's executor.
    pub(super) fn observe(&mut self, observation: Observation<PersonaId>) {
        self.core.observe(observation);
    }
}

/// What the lane sees of one turn's mind now: her turn's own facts (the lane's history fills her measurements).
fn mind(turn: &Turn) -> Mind<PersonaId> {
    let phase = match turn.phase {
        Phase::Prefilling { pos } => lane::Phase::Prefill { remaining: turn.prompt.len().saturating_sub(pos) as u64, at: pos as u64 },
        // before she resumes, her reuse is unknown: her chunk is sized as if it started at the deepest she can be
        Phase::Waiting => lane::Phase::Prefill { remaining: turn.prompt.len() as u64, at: turn.prompt.len() as u64 },
        Phase::Decoding { .. } => lane::Phase::Decode,
    };
    Mind {
        mind: turn.id,
        urgency: turn.req.urgency,
        waited: turn.ready_since.elapsed(),
        deadline: turn.req.urgency.wait_bound(),
        phase,
        kv_bytes: Measured::Unmeasured,
        cold_bytes: Measured::Unmeasured,
        remaining: Measured::Unmeasured,
        step: Measured::Unmeasured,
        switch_in: Measured::Unmeasured,
        overhead: Measured::Unmeasured,
        depth: Measured::Unmeasured,
        prefix_hit: Measured::Unmeasured,
    }
}

/// What the lane picked to step: one turn, or a batch.
pub(in crate::inference::backends::persona_scheduler) enum Picked {
    One(usize),
    /// The turns in `Lanes::batch`, the running mind's first: a buffer the lane owns and refills.
    Batch,
}

impl Driver<'_, '_> {
    /// The turn the next step advances, or `None` with no turns. A mind is one serial queue, so only
    /// her oldest turn is offered.
    pub(super) fn pick(&mut self, turns: &mut [Turn]) -> Option<Picked> {
        let active = self.engine.active();
        let most = std::num::NonZeroU64::MIN.saturating_add(self.batch.get() as u64 - 1); // the batch is non-zero, so a step moves at least one token
        let learning_waiting = self.learning.waiting_jobs();
        let lanes = &mut self.lane;
        lanes.tokens = self.batch.get();
        lanes.core.begin();
        lanes.slots.clear();
        lanes.running = None;
        for (index, turn) in turns.iter().enumerate() {
            // her oldest turn only: an earlier turn of hers is the one offered
            if turns[..index].iter().any(|earlier| earlier.id == turn.id) {
                continue;
            }
            if active == Some(turn.id) && !matches!(turn.phase, Phase::Waiting) {
                lanes.core.offer(mind(turn), true);
                lanes.running = Some(index);
            } else if lanes.core.offer(mind(turn), false) {
                lanes.slots.push(index);
            }
        }
        let step = match lanes.core.decide(lanes.origin.elapsed(), most, learning_waiting) {
            Closed::Decided(step) => step,
            Closed::Undecided => return lanes.slots.first().copied().or(lanes.running).map(Picked::One),
        };
        // booked to the running mind's turn: each decision that offered her a batch, and each that chose one, so her
        // row tells a batch never offered from one offered and not chosen
        if let Some(turn) = lanes.running.and_then(|running| turns.get_mut(running)) {
            turn.spent.batch_offered += u64::from(step.batch_offered);
            turn.spent.batch_chosen += u64::from(matches!(step.action, lane::Action::Batch(_)));
        }
        lanes.tokens = step.tokens as usize; // lossless: at most `most`, the batch, itself a usize
        match step.action {
            lane::Action::Continue => lanes.running.map(Picked::One),
            lane::Action::Switch(slot) => lanes.slots.get(usize::from(slot)).copied().map(Picked::One),
            // the running mind and the ready minds whose bits are set: one step for all of them
            lane::Action::Batch(mask) => {
                lanes.batch.clear();
                lanes.batch.extend(lanes.running);
                lanes.batch.extend(lanes.slots.iter().enumerate().filter(|&(bit, _)| (mask >> bit) & 1 == 1).map(|(_, &slot)| slot));
                Some(Picked::Batch)
            }
            lane::Action::Idle => lanes.running.or(lanes.slots.first().copied()).map(Picked::One),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the lane's learned state not keeping the saved-state contract (absent, matched,
    // another model's state, corrupt), so a restart would resume what was learned on another model.
    #[test]
    fn the_learned_lane_keeps_every_saved_state_outcome() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let live = LaneContract { algorithm: "cost-model", model: "qwen3.6-35b-a3b".to_owned() };
        let other = LaneContract { algorithm: "cost-model", model: "qwen2.5-0.5b".to_owned() };
        continuum_saved_state::round_trip::every_outcome::<LearnedLane>(dir.path(), uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, live.model.as_bytes()), live, Some(other), vec![1, 2, 3]);
    }
}
