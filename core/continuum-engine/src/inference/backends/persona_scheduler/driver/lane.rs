//! The lane on the Core: which mind's generation runs next, decided when the Core is free. One mind is
//! on the Core at a time and keeps it, with the whole window and the whole budget, until her generation
//! ends (Joel, 2026-12-04: "The tokens are not divided! Swap doesn't mix." "We don't do them
//! concurrently! It's one per core so they get whole budget."); `on_core` is that rule. The next mind is
//! chosen
//! by a lane algorithm created by name from `continuum_sage::decide::cases::lane::algorithms` (the
//! scheduler's configuration names it), over the lane's history, which this driver feeds as the
//! executor: every switch, step, turn end, reuse and residency it measures. Stepping minds
//! alternately divided every generation (the M5, 2026-12-04 09:33-13:29Z, 49f28069d9: 20-56 swaps a
//! turn; Aris's 48-token turns were 1.3 s of decode in 43-50 s).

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

/// The facts a learned state holds under: the algorithm that learned it, on which model, at how many streams the Core
/// binds at once (the stream count decides how a mind moves, by pointer or by copy, and how wide a batch is, so a
/// switch cost and a policy learned at one count do not hold at another).
#[derive(serde::Serialize)]
pub(super) struct LaneContract {
    algorithm: &'static str,
    model: String,
    streams: u32,
}

impl SavedState for LearnedLane {
    const KIND: &'static str = "lane-learned";
    /// 2: the lane's whole learned state (its algorithm's, the chunk race's, this Core's measured fits: `LaneCore::save`)
    /// under a contract that names the stream count. 1 held the algorithm's bytes only.
    const FORMAT: u32 = 2;
    const RETENTION: Retention = Retention::PerKey { bound: "one per model this node has served" };
    /// The served model's class: a v5 uuid of its name, so each model keeps what was learned on it.
    type Key = uuid::Uuid;
    type Contract = LaneContract;
    type Value = Vec<u8>;
    type Medium = OwnedFile;

    fn upgrade(found: u32, old: serde_json::Value) -> Option<Vec<u8>> { // cold: the saved-state contract's upgrade hook hands an old file's value, once per load
        match found {
            1 => serde_json::from_value::<Vec<u8>>(old).ok().map(Self::from_algorithm), // cold: disk boundary, a format-1 value read once at resume
            _ => None,
        }
    }
}

impl Rebuildable for LearnedLane {}

impl LearnedLane {
    /// A format-1 state (the algorithm's bytes alone) as the format-2 parts: the algorithm's part, the chunk race's and
    /// the history's empty (each starts fresh). A node's learned policy (the 5090's linear-ucb gen 34, 2026-12-03)
    /// survives the change; its stream count was not recorded, so it is adopted at the count the node runs now.
    fn from_algorithm(algorithm: Vec<u8>) -> Vec<u8> {
        let mut parts = Vec::with_capacity(algorithm.len() + 32); // cold: once, at an upgrade
        for part in [algorithm.as_slice(), &[], &[], &[]] {
            parts.extend_from_slice(&(part.len() as u64).to_le_bytes()); // usize to u64: lossless on every target we build
            parts.extend_from_slice(part);
        }
        parts
    }
}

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
    /// The verdicts its saved state already holds: a new one (a winner promoted, a challenger retired) is kept at once.
    kept_verdicts: u64,
    /// A verdict's write failed: it is retried at each turn's end until one commits.
    retrying: bool,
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
            kept_verdicts: 0,
            retrying: false,
            algorithm,
        })
    }

    /// Resume what the algorithm learned on this node for `model`, kept in `home`. Nothing saved, or
    /// another algorithm's or model's state, starts unlearned (the store has probed what it
    /// found); bytes the algorithm refuses are probed and it starts there too.
    pub(super) fn resume(&mut self, home: &Path, model: &str, streams: std::num::NonZeroU32) {
        let store = Store::<LearnedLane>::at(home.join(LearnedLane::KIND)); // cold: once, at start
        let class = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, model.as_bytes());
        let contract = LaneContract { algorithm: self.algorithm, model: model.to_owned(), streams: streams.get() }; // cold: once, at start
        let saved = store.load_rebuildable(&class, &contract);
        if !saved.is_empty() {
            let loaded = self.core.load(&saved);
            let parts = [("algorithm", &loaded.decider), ("chunk sizing", &loaded.sizing), ("history", &loaded.history), ("chunk calibration", &loaded.calibration)];
            for (part, refused) in parts.iter().filter_map(|(part, result)| result.as_ref().err().map(|refused| (part, refused))) {
                continuum_base::probe!(class = "persona.lane.learned_refused", algorithm = self.algorithm, part = *part, refused = ?refused, "a part of the lane's saved state was refused; that part learns again from its start");
            }
            if loaded.trailing > 0 {
                continuum_base::probe!(class = "persona.lane.learned_trailing", algorithm = self.algorithm, trailing = loaded.trailing as u64, "the lane's saved state ran past its last part");
            }
        }
        self.learned = Some((store, class, contract));
    }

    /// Keep what the lane has learned: at a verdict, at a turn's end while a verdict is still unkept, and at the
    /// stop. A verdict counts as kept only once its write committed; a failed write (probed by the store) is tried
    /// again at the next turn's end, never at every step, and the last committed state stays on disk meanwhile.
    pub(super) fn save(&mut self) {
        let Some((store, class, contract)) = &self.learned else { return };
        let verdicts = self.core.verdicts();
        let mut state = Vec::new(); // cold: at a verdict, a turn's end with one unkept, and the stop
        self.core.save(&mut state);
        if store.save(class, contract, &state).is_ok() {
            self.kept_verdicts = verdicts;
        }
    }

    /// A verdict the saved state does not yet hold (its write failed or has not happened).
    fn unkept(&self) -> bool {
        self.learned.is_some() && self.core.verdicts() != self.kept_verdicts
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
        let ended = matches!(observation, Observation::TurnEnded { .. });
        self.core.observe(observation);
        if ended && self.retrying {
            self.save(); // cold: a turn's end, only while a verdict's write has failed
            self.retrying = self.unkept();
        }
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

/// The turn that holds the Core: the oldest turn of the mind on it, once that turn has begun (prefilling
/// or decoding). `None` when the Core is free: nobody is on it, or the mind on it has only a turn that
/// has not begun.
fn on_core(active: Option<PersonaId>, turns: impl Iterator<Item = (PersonaId, bool)>) -> Option<usize> {
    let active = active?;
    turns.enumerate().find(|(_, (mind, _))| *mind == active).and_then(|(index, (_, begun))| begun.then_some(index))
}

/// What the lane picked to step: one turn, or a batch.
pub(in crate::inference::backends::persona_scheduler) enum Picked {
    One(usize),
    /// The turns in `Lanes::batch`, the running mind's first: a buffer the lane owns and refills.
    Batch,
}

impl Driver<'_, '_> {
    /// The turn whose generation is running on the Core, if one is: it takes every step until it ends.
    pub(super) fn generating(&self, turns: &[Turn]) -> Option<usize> {
        on_core(self.engine.active(), turns.iter().map(|turn| (turn.id, !matches!(turn.phase, Phase::Waiting))))
    }

    /// The turn the next step advances, or `None` with no turns. A mind is one serial queue, so only
    /// her oldest turn is offered.
    pub(super) fn pick(&mut self, turns: &mut [Turn]) -> Option<Picked> {
        // Her generation is whole: the mind on the Core mid-generation takes the next step, a full chunk, and
        // nobody is offered beside her. The lane is asked only when the Core is free.
        if let Some(held) = self.generating(turns) {
            self.lane.tokens = self.batch.get();
            return Some(Picked::One(held));
        }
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
        let closed = lanes.core.decide(lanes.origin.elapsed(), most, learning_waiting);
        // a verdict since the last save: the winner (or a retirement) is kept now, never only at a stop a crash skips.
        // cold: a verdict comes after many settled trials, a handful in an hour
        if lanes.core.verdicts() != lanes.kept_verdicts && !lanes.retrying {
            lanes.retrying = true; // one attempt here; a failure is retried at turn ends, never at every step
            lanes.save();
            lanes.retrying = lanes.unkept();
        }
        let step = match closed {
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

    // what this catches: a generation divided between minds (the M5, 2026-12-04, 49f28069d9: Aris's 48-token
    // turns took 50 swaps and 43-50 s for 1.3 s of decode, one step of hers between each second of Aiko's).
    // The mind on the Core mid-generation holds it whoever waits; the Core is free only with nobody on it or
    // with her turn not begun.
    #[test]
    fn the_mind_on_the_core_holds_it_until_her_generation_ends() {
        let (aiko, aris) = (PersonaId(uuid::Uuid::from_u128(1)), PersonaId(uuid::Uuid::from_u128(2)));
        // Aris waits, Aiko is mid-generation: Aiko's turn, wherever it sits in the queue
        assert_eq!(on_core(Some(aiko), [(aris, false), (aiko, true)].into_iter()), Some(1));
        // her oldest turn only: a later turn of hers is not the one that holds
        assert_eq!(on_core(Some(aiko), [(aiko, true), (aris, false), (aiko, false)].into_iter()), Some(0));
        // the mind on the Core has not begun her turn: the Core is free and the lane chooses
        assert_eq!(on_core(Some(aiko), [(aris, false), (aiko, false)].into_iter()), None);
        // her generation ended (her turn is gone) or nobody is on the Core: free
        assert_eq!(on_core(Some(aiko), [(aris, false)].into_iter()), None);
        assert_eq!(on_core(None, [(aris, false), (aiko, false)].into_iter()), None);
    }

    // what this catches: the lane's learned state not keeping the saved-state contract (absent, matched,
    // another model's state, corrupt), so a restart would resume what was learned on another model.
    #[test]
    fn the_learned_lane_keeps_every_saved_state_outcome() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let live = LaneContract { algorithm: "cost-model", model: "qwen3.6-35b-a3b".to_owned(), streams: 1 };
        // another stream count: a switch cost and a policy learned by pointer moves do not hold for copies
        let other = LaneContract { algorithm: "cost-model", model: "qwen3.6-35b-a3b".to_owned(), streams: 2 };
        continuum_saved_state::round_trip::every_outcome::<LearnedLane>(dir.path(), uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, live.model.as_bytes()), live, Some(other), vec![1, 2, 3]);
    }

    // what this catches: a verdict whose write failed counted as kept, so a crash before the next verdict loses the
    // winner (Codex on 53718f6b5e). The write fails (its directory is a file), the verdict stays unkept; the next turn's
    // end writes it once the directory can be made, and the state loads back.
    #[test]
    fn a_failed_save_is_retried_at_the_next_turn_end() {
        let home = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let capture = super::super::super::lane_capture::LaneCapture::none();
        let mut lanes = Lanes::new("cost-model", &capture).expect("test: the algorithm exists"); // expect: the test's own precondition
        let blocked = home.path().join(LearnedLane::KIND);
        std::fs::write(&blocked, b"a file where its directory goes").expect("test: block the store"); // expect: the test's own precondition
        let streams = std::num::NonZeroU32::MIN;
        lanes.resume(home.path(), "qwen3.6-35b-a3b", streams);
        lanes.kept_verdicts = 1; // a verdict the saved state does not hold (the lane has reached none: it is 0)
        lanes.retrying = true;
        lanes.save();
        assert!(lanes.unkept(), "a failed write leaves the verdict unkept");
        std::fs::remove_file(&blocked).expect("test: unblock the store"); // expect: the test's own precondition
        lanes.observe(Observation::TurnEnded { mind: PersonaId(uuid::Uuid::nil()), decoded: 1 });
        assert!(!lanes.unkept() && !lanes.retrying, "the next turn's end writes it");
        let mut resumed = Lanes::new("cost-model", &capture).expect("test: the algorithm exists"); // expect: the test's own precondition
        resumed.resume(home.path(), "qwen3.6-35b-a3b", streams);
        let mut state = Vec::new();
        resumed.core.save(&mut state);
        let mut written = Vec::new();
        lanes.core.save(&mut written);
        assert_eq!(state, written, "what it wrote loads back");
    }

    // what this catches: the format change discarding a node's learned policy (the 5090's linear-ucb gen 34). A
    // format-1 value (the algorithm's bytes) becomes the algorithm's part, the other parts empty.
    #[test]
    fn a_format_one_state_keeps_the_algorithm() {
        let upgraded = LearnedLane::upgrade(1, serde_json::json!([7, 8, 9])).expect("test: format 1 upgrades"); // expect: the test's own assertion
        let mut want = 3u64.to_le_bytes().to_vec();
        want.extend_from_slice(&[7, 8, 9]);
        for _ in 0..3 {
            want.extend_from_slice(&0u64.to_le_bytes());
        }
        assert_eq!(upgraded, want);
        assert_eq!(LearnedLane::upgrade(0, serde_json::json!([7])), None, "a file from before the envelope is not guessed at");
    }
}
