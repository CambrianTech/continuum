//! The lane on the Core: which mind's generation runs next, decided when the Core is free. One mind is
//! on the Core at a time and keeps it, with the whole window and the whole budget, until her generation
//! ends (Joel, 2026-12-04: "The tokens are not divided! Swap doesn't mix." "We don't do them
//! concurrently! It's one per core so they get whole budget."); `on_core` is that rule. The Core's
//! context holds one sequence: no step decodes two minds and nobody is bound beside her. The next mind is chosen
//! by a lane algorithm created by name from `continuum_sage::decide::cases::lane::algorithms` (the
//! scheduler's configuration names it), over the lane's history, which this driver feeds as the
//! executor: every switch, step, turn end, reuse and residency it measures. Stepping minds
//! alternately divided every generation (the M5, 2026-12-04 09:33-13:29Z, 49f28069d9: 20-56 swaps a
//! turn; Aris's 48-token turns were 1.3 s of decode in 43-50 s).

use std::path::Path;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::Urgency;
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

/// The facts a learned state holds under: the algorithm that learned it, on which model. `streams` is the Core's one
/// sequence, always [`ONE_STREAM`]: the field stays in the saved contract so the lane a node learned at one stream
/// still matches and resumes, and a state saved at any other count does not.
#[derive(serde::Serialize)]
pub(super) struct LaneContract {
    algorithm: &'static str,
    model: String,
    streams: u32,
}

/// The Core holds one sequence: what every saved lane contract says.
const ONE_STREAM: u32 = 1;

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
    /// Ready slot `i` is turn `slots[i]`.
    slots: Vec<usize>,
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
    pub(super) fn resume(&mut self, home: &Path, model: &str) {
        let store = Store::<LearnedLane>::at(home.join(LearnedLane::KIND)); // cold: once, at start
        let class = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, model.as_bytes());
        let contract = LaneContract { algorithm: self.algorithm, model: model.to_owned(), streams: ONE_STREAM }; // cold: once, at start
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

    /// A learning job may run now (the background class is owed and the queue has room for one).
    pub(super) fn learning_owed(&self) -> bool {
        self.core.learning_owed()
    }

    /// A learning job ran for `took`: the background class's service, and its measured cost a job.
    pub(super) fn learned(&mut self, took: Duration) {
        self.core.learned(took);
    }

    /// How many tokens the step just picked may move.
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

/// Whether a generation at `held` urgency gives the Core up at this step: it is background work (no wait bound: a
/// dream, a probe) and a mind with a wait bound is waiting. A whole generation is a mind's own budget against her peers
/// (Joel, 2026-12-04), never background work's against a mind who must act within the act bound: on the 5090
/// (6efd0ca17d, 2026-12-06 11:26-11:41Z) one-offs generated 92% of the tokens while a resident with 95,091 of her
/// 96,121 tokens warm waited 131 s of her 148 s turn. The yielded one-off is parked with her blocks and resumes
/// where she stopped once the lane picks her again.
fn yields(held: Urgency, waiting: impl Iterator<Item = Urgency>) -> bool {
    held.wait_bound().is_none() && waiting.into_iter().any(|urgency| urgency.wait_bound().is_some())
}

impl Driver<'_, '_> {
    /// With a stream per bound mind, generations need not be whole: the bound minds mid-generation step together (a
    /// batch step, driver/batch_step.rs), and a mind waiting to begin is prefilled between their steps when she is
    /// bound or a stream is free, one chunk at a time, never two in a row while they wait. The chunk is sized within
    /// their slack by the lane, as a generation's own is. `None`: the single-stream rule below decides.
    fn interleave(&mut self, turns: &[Turn], most: std::num::NonZeroU64) -> Option<usize> {
        if self.streams < 2 {
            return None;
        }
        let decoding = self.bound_decoding(turns);
        if self.prefilled_last {
            if let Some(&first) = decoding.first() {
                return Some(first);
            }
        }
        let room = self.bound() < self.streams;
        let starting = turns.iter().enumerate().position(|(index, turn)| {
            !turns[..index].iter().any(|earlier| earlier.id == turn.id)
                && !matches!(turn.phase, Phase::Decoding { .. })
                && (self.is_bound(turn.id) || room)
        });
        match starting {
            Some(index) => {
                self.lane.tokens = self.lane.core.held_tokens(mind(&turns[index]), most) as usize; // lossless: at most `most`, the batch, a usize
                Some(index)
            }
            None => decoding.first().copied(),
        }
    }

    /// The turn whose generation holds the Core, if one does: it takes every step until it ends, unless it is
    /// background work a bounded mind waits behind (`yields`).
    pub(super) fn generating(&self, turns: &[Turn]) -> Option<usize> {
        let held = on_core(self.engine.active(), turns.iter().map(|turn| (turn.id, !matches!(turn.phase, Phase::Waiting))))?;
        (!yields(turns[held].req.urgency, turns.iter().map(|turn| turn.req.urgency))).then_some(held)
    }

    /// The turn the next step advances, or `None` with no turns. A mind is one serial queue, so only
    /// her oldest turn is offered.
    pub(super) fn pick(&mut self, turns: &[Turn]) -> Option<usize> {
        let most = std::num::NonZeroU64::MIN.saturating_add(self.batch.get() as u64 - 1); // the batch is non-zero, so a step moves at least one token
        if let Some(next) = self.interleave(turns, most) {
            return Some(next);
        }
        // Her generation is whole: the mind on the Core mid-generation takes the next step, sized by the lane within the
        // act bound. The lane is asked to choose only when the Core is free, so it is never offered a running mind.
        if let Some(held) = self.generating(turns) {
            self.lane.tokens = self.lane.core.held_tokens(mind(&turns[held]), most) as usize; // lossless: at most `most`, the batch, itself a usize
            return Some(held);
        }
        let learning_waiting = self.learning.waiting_jobs();
        let lanes = &mut self.lane;
        lanes.tokens = self.batch.get();
        lanes.core.begin();
        lanes.slots.clear();
        for (index, turn) in turns.iter().enumerate() {
            // her oldest turn only: an earlier turn of hers is the one offered
            if turns[..index].iter().any(|earlier| earlier.id == turn.id) {
                continue;
            }
            if lanes.core.offer(mind(turn), false) {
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
            Closed::Undecided => return lanes.slots.first().copied(),
        };
        lanes.tokens = step.tokens as usize; // lossless: at most `most`, the batch, itself a usize
        match step.action {
            lane::Action::Switch(slot) => lanes.slots.get(usize::from(slot)).copied(),
            // nobody is running when the lane is asked: there is no generation to continue
            lane::Action::Continue => None,
            // the Core holds one sequence, so this steps the first ready mind; sage's `Batch` goes with its own deletion
            lane::Action::Idle | lane::Action::Batch(_) => lanes.slots.first().copied(),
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

    // what this catches: background work holding the Core for its whole generation while a resident with a wait bound
    // waits behind it (the 5090, 6efd0ca17d, 2026-12-06: a warm resident waited 131 s behind dream one-offs). A dream
    // yields to a bounded mind; a bounded mind's generation is whole against every waiter; background alone keeps it.
    #[test]
    fn background_work_yields_the_core_to_a_bounded_mind() {
        use Urgency::{Content, Urgent, Want};
        assert!(yields(Content, [Content, Want].into_iter()), "a dream gives the Core to a resident who wants it");
        assert!(yields(Content, [Urgent, Content].into_iter()), "and to one addressed");
        assert!(!yields(Content, [Content, Content].into_iter()), "background behind background keeps its generation whole");
        assert!(!yields(Want, [Want, Urgent].into_iter()), "a resident's generation is whole against her peers");
    }

    // what this catches: the lane's learned state not keeping the saved-state contract (absent, matched,
    // another model's state, corrupt), so a restart would resume what was learned on another model.
    #[test]
    fn the_learned_lane_keeps_every_saved_state_outcome() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let live = LaneContract { algorithm: "cost-model", model: "qwen3.6-35b-a3b".to_owned(), streams: ONE_STREAM };
        // another algorithm's state: what it learned is not this one's
        let other = LaneContract { algorithm: "linear-ucb", model: "qwen3.6-35b-a3b".to_owned(), streams: ONE_STREAM };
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
        lanes.resume(home.path(), "qwen3.6-35b-a3b");
        lanes.kept_verdicts = 1; // a verdict the saved state does not hold (the lane has reached none: it is 0)
        lanes.retrying = true;
        lanes.save();
        assert!(lanes.unkept(), "a failed write leaves the verdict unkept");
        std::fs::remove_file(&blocked).expect("test: unblock the store"); // expect: the test's own precondition
        lanes.observe(Observation::TurnEnded { mind: PersonaId(uuid::Uuid::nil()), decoded: 1 });
        assert!(!lanes.unkept() && !lanes.retrying, "the next turn's end writes it");
        let mut resumed = Lanes::new("cost-model", &capture).expect("test: the algorithm exists"); // expect: the test's own precondition
        resumed.resume(home.path(), "qwen3.6-35b-a3b");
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
