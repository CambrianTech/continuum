//! The lane on the Core: which mind takes the next step, decided at every step with the mind on the Core
//! offered as running beside every ready mind (Joel, 2026-12-06: SAGE accounts for every path that can make another
//! mind wait, "100% coverage"; asked whether a running generation may be switched out, "Let the lane switch"). One
//! mind leads the Core at a time (Joel, 2026-12-04: "Swap doesn't mix"): every bound mind has a stream of her own, and
//! the minds bound beside the lead mid-decode step with her (batch_step.rs; THE-LANE-ON-SAGE.md, open question 1).
//! Whether she keeps the lead for her next step or another mind takes it is the lane's priced
//! choice, recorded with what it saw; a hold the lane never saw was a wait no owner could act on (the M5, 2026-12-06:
//! 231 `sage.decide.violated`, waits of 7-439 s behind other minds' whole turns, and no decode step in the lane's
//! record since 2026-12-04). The next mind is chosen
//! by a lane algorithm created by name from `continuum_sage::decide::cases::lane::algorithms` (the
//! scheduler's configuration names it), over the lane's history, which this driver feeds as the
//! executor: every switch, step, turn end, reuse and residency it measures. Stepping minds
//! alternately divided every generation (the M5, 2026-12-04 09:33-13:29Z, 49f28069d9: 20-56 swaps a
//! turn; Aris's 48-token turns were 1.3 s of decode in 43-50 s).

use std::path::Path;
use std::time::{Duration, Instant};

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::cases::lane::{self, Seen};
use continuum_sage::decide::cases::lane_core::{Closed, LaneCore, Learned, Trained};
use continuum_sage::decide::cases::lane_history::Observation;
use continuum_sage::decide::{Decider, Measured, Unknown};
use continuum_saved_state::{positional, Contract, Encoded, OwnedFile, Rebuildable, Retention, SavedState, Store, Undecodable, Unencodable};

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
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(super) struct LaneContract {
    algorithm: String,
    model: String,
    streams: u32,
}

/// Written by position; a load names the first field that differs.
impl Encoded for LaneContract {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for LaneContract {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        if self.algorithm != saved.algorithm {
            Some("algorithm")
        } else if self.model != saved.model {
            Some("model")
        } else if self.streams != saved.streams {
            Some("streams")
        } else {
            None
        }
    }
}

/// The Core holds one sequence: what every saved lane contract says.
const ONE_STREAM: u32 = 1;

impl SavedState for LearnedLane {
    const KIND: &'static str = "lane-learned";
    /// 6: what each size of a lesson's unit measured, a unit at a time, what is decoded again to reach one apart
    /// (`lesson_unit::Climb`); 5 judged a size by a whole lesson, 4 kept a line for them in the history.
    /// 3 was the lane's learned state (its algorithm's and this Core's measured fits: `LaneCore::save`) under a
    /// contract that names the stream count; 2 held the chunk race and its calibration too, 1 the algorithm's bytes
    /// only: all refused, and the lane learns again.
    const FORMAT: u32 = 6;
    const RETENTION: Retention = Retention::PerKey { bound: "one per model this node has served" };
    /// The served model's class: a v5 uuid of its name, so each model keeps what was learned on it.
    type Key = uuid::Uuid;
    type Contract = LaneContract;
    type Value = Vec<u8>;
    type Medium = OwnedFile;
}

impl Rebuildable for LearnedLane {}

/// When a bound mind steps next, as the lane saw her at its last choice, farthest first. A stream is given up in this
/// order when every one is bound and a mind is coming (arrival.rs, `leaver`): the lane is the one owner of who steps
/// next, so who steps last is read from it, never from a second picture of the turns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum NextStep {
    /// No turn of hers is in flight: nothing says when.
    NoTurn,
    /// When she next leads a step: her turn has not begun, or she is prefilling, and only the lead prefills. Beside
    /// another mind she holds a stream no step uses.
    WhenLed,
    /// At every step: she decodes, and every bound mind mid-decode steps in the one batch (batch_step.rs).
    EveryStep,
}

/// The lane's state, owned by the driver: the lane's decision path (`LaneCore`, the one owner the replays drive too),
/// and the map from what it decided to this driver's turns.
pub(super) struct Lanes {
    core: LaneCore<PersonaId>,
    /// Ready slot `i` is turn `slots[i]`.
    slots: Vec<usize>,
    /// The most prompt rows the step just picked may prefill (`lane_core::Step::rows`).
    rows: Option<std::num::NonZeroU32>,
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
    pub(super) fn credit(&mut self, turn: &mut Turn, end: lane::StepEnd) {
        if let Some(mut member) = turn.spent.service.take() {
            member.end = end;
            self.core.member(member);
        }
    }

    /// The lane running the algorithm registered as `algorithm`; refused when no such one exists.
    pub(super) fn new(algorithm: &'static str, capture: &super::super::lane_capture::LaneCapture) -> Result<Self, Unknown> {
        let policy = lane::algorithms::<PersonaId>()?.create(algorithm)?;
        let decider = match capture.sinks() {
            Some(sinks) => Decider::new(policy, lane::DECISIONS).capturing(&sinks.lane),
            None => Decider::new(policy, lane::DECISIONS),
        }; // cold: the lane is built once, with the driver
        Ok(Self {
            core: LaneCore::new(decider),
            slots: Vec::new(), // cold: built once; refilled in place
            rows: None,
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
        let contract = LaneContract { algorithm: self.algorithm.to_owned(), model: model.to_owned(), streams: ONE_STREAM }; // cold: once, at start
        let saved = store.load_rebuildable(&class, &contract);
        if !saved.is_empty() {
            let loaded = self.core.load(&saved);
            let parts = [("algorithm", &loaded.decider), ("history", &loaded.history), ("lesson-unit", &loaded.unit)];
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

    /// The most prompt rows the step just picked may prefill: background credit or a short restore beside bounded peers. `None`: the
    /// whole batch.
    pub(super) fn prefill_rows(&self) -> Option<std::num::NonZeroU32> {
        self.rows
    }

    /// The learning jobs' share of the Core has paid for one: it runs before the next step.
    pub(super) fn learning_owed(&self) -> bool {
        self.core.learning_owed()
    }

    /// The context rows a lesson's visit carries while turns wait.
    pub(super) fn learning_rows(&self) -> std::num::NonZeroU32 {
        self.core.learning_rows()
    }

    /// The rows of one tile of the reply that begins now ([`LaneCore::learning_tile`]).
    pub(super) fn learning_tile(&self, context: u64, most: std::num::NonZeroU32) -> std::num::NonZeroU32 {
        self.core.learning_tile(context, most)
    }

    /// The walk's unit trained: what the next one's size is learned from ([`LaneCore::trained`]).
    pub(super) fn trained(&mut self, unit: Trained) {
        self.core.trained(unit);
    }

    /// The most reply rows the walk's next unit trains ([`LaneCore::learning_unit`]).
    pub(super) fn learning_unit(&mut self, context: u64, most: std::num::NonZeroU32) -> std::num::NonZeroU32 {
        self.core.learning_unit(context, most)
    }

    /// No turn is left on the Core: the lane closes its last decision, and nobody owes anybody until the next.
    pub(super) fn rest(&mut self) {
        self.core.rest(self.origin.elapsed());
    }

    /// A learning job ran, and what the time went to.
    pub(super) fn learned(&mut self, job: Learned) {
        self.core.learned(job);
    }

    /// The least slack any other mind has left before her wait bound, as the lane last saw them: how long a step of
    /// `her` may hold the Core without carrying another past it. `None` when nobody else waits under a bound.
    pub(super) fn slack_beside(&self, her: PersonaId) -> Option<Duration> {
        let seen = self.core.situation();
        seen.running.iter().chain(seen.ready.iter()).filter(|other| other.mind != her)
            .filter_map(|other| other.deadline.map(|bound| bound.saturating_sub(other.waited))).min()
    }

    /// When `mind` steps next and her frames unserved, as the lane saw her at its last choice: her offered turn's
    /// phase, and the one clock it ages every mind by.
    pub(super) fn next_step(&self, mind: PersonaId) -> (NextStep, Measured<u64>) {
        let seen = self.core.situation();
        match seen.running.iter().chain(seen.ready.iter()).find(|offered| offered.mind == mind) {
            Some(offered) => {
                let next = match offered.phase {
                    lane::Phase::Prefill { .. } => NextStep::WhenLed,
                    lane::Phase::Decode => NextStep::EveryStep,
                };
                (next, offered.unserved)
            }
            None => (NextStep::NoTurn, self.core.unserved(&mind)),
        }
    }

    /// What a read costs by depth and what a token costs to write, as the lane's history measured them: `None`
    /// before a prefill step.
    pub(super) fn read_cost(&self) -> Option<(continuum_sage::decide::DepthCost, Option<Duration>)> {
        let write = match self.core.write_cost() {
            Measured::Value(seconds) => Duration::try_from_secs_f64(seconds).ok(), // ok: a mean no Duration holds is no measurement
            Measured::Unmeasured => None,
        };
        Some((self.core.depth_cost()?, write))
    }

    pub(super) fn unassigned_members(&self) -> u64 {
        self.core.unassigned_members()
    }

    /// The engine's frame: steps taken in this incarnation, as the lane's history counts them.
    pub(super) fn frame(&self) -> u64 {
        self.core.frame()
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

/// The lane answers the horizon's clock: its history's frame and each mind's frames unserved.
impl continuum_sage::readiness::Served<PersonaId> for Lanes {
    fn now(&self) -> continuum_sage::readiness::Frame {
        continuum_sage::readiness::Frame(self.core.frame())
    }

    fn unserved(&self, mind: &PersonaId) -> continuum_sage::decide::Measured<u64> {
        self.core.unserved(mind)
    }
}

/// What the lane is told of one turn's mind now: her turn's own facts, and how long she has held the Core as the
/// engine that bound her records it (`holding`: one owner of who holds the Core, whatever bound her). The lane's
/// history answers her costs.
fn seen(turn: &Turn, holding: Option<(PersonaId, Duration)>) -> Seen<PersonaId> {
    let phase = match turn.phase {
        Phase::Prefilling { pos } => lane::Phase::Prefill { remaining: turn.rows.saturating_sub(pos) as u64, at: pos as u64 },
        // before she resumes, her reuse is unknown: her chunk is sized as if it started at the deepest she can be
        Phase::Waiting => lane::Phase::Prefill { remaining: turn.rows as u64, at: turn.rows as u64 },
        Phase::Decoding { .. } => lane::Phase::Decode,
    };
    let held = match holding {
        Some((holder, held)) if holder == turn.id => held,
        Some(_) | None => Duration::ZERO, // another holds the Core, or nobody: she has held it for none of it
    };
    Seen { mind: turn.id, urgency: turn.req.urgency, waited: turn.ready_since.elapsed(), deadline: turn.req.urgency.wait_bound(), phase, held }
}

/// The turn that holds the Core: the oldest turn of the mind on it, once that turn has begun (prefilling
/// or decoding). `None` when the Core is free: nobody is on it, or the mind on it has only a turn that
/// has not begun.
fn on_core(active: Option<PersonaId>, turns: impl Iterator<Item = (PersonaId, bool)>) -> Option<usize> {
    let active = active?;
    turns.enumerate().find(|(_, (mind, _))| *mind == active).and_then(|(index, (_, begun))| begun.then_some(index))
}

impl Driver<'_, '_> {
    /// The engine's batch as a count of token positions, for slicing a prompt or a lesson.
    pub(super) fn batch_tokens(&self) -> usize {
        self.batch.get() as usize // u32 to usize: lossless on every target this runs on
    }

    /// The turn whose generation is running on the Core, if one is: offered to the lane as running at every step.
    pub(super) fn generating(&self, turns: &[Turn]) -> Option<usize> {
        on_core(self.engine.active(), turns.iter().map(|turn| (turn.id, !matches!(turn.phase, Phase::Waiting))))
    }

    /// The turn the next step advances, or `None` with no turns. A mind is one serial queue, so only
    /// her oldest turn is offered. The lane decides every step, whatever the streams: every ready mind is offered
    /// under her wait bound. When it picks a bound mind mid-generation, every bound mind mid-generation steps with her
    /// (driver.rs, `decode_batch`); a prefill step is the whole batch, its decoders riding (`prefill_beside`).
    pub(super) fn pick(&mut self, turns: &[Turn]) -> Option<usize> {
        // The mind on the Core mid-generation is offered as running: continuing her is a choice the lane makes and records.
        let running = self.generating(turns);
        let learning_waiting = self.learning.waiting_jobs();
        let holding = self.engine.holding();
        let (arrival, engine) = (&self.arrival, &self.engine);
        // a turn whose mind waits for room is not offered until the room changes (driver/arrival.rs)
        let offered = arrival.offers(turns.iter().map(|turn| (turn.id, turn.req.urgency)));
        let waits_for_room = |turn: &Turn| {
            let bound = engine.active() == Some(turn.id) || engine.beside().any(|bound| bound == turn.id);
            !bound && !offered(turn.id, turn.req.urgency)
        };
        let lanes = &mut self.lane;
        // the engine's batch: what a prefill step moves, as the lane prices it
        lanes.core.batch_carries(self.batch);
        lanes.core.begin(engine.active());
        lanes.slots.clear();
        for (index, turn) in turns.iter().enumerate() {
            // her oldest turn only: an earlier turn of hers is the one offered
            if turns[..index].iter().any(|earlier| earlier.id == turn.id) {
                continue;
            }
            if running != Some(index) && waits_for_room(turn) {
                continue;
            }
            if running == Some(index) {
                lanes.core.offer_request(seen(turn, holding), true, Some(lane::Request(*turn.req.request.as_uuid().as_bytes())));
                continue;
            }
            lanes.core.offer_request(seen(turn, holding), false, Some(lane::Request(*turn.req.request.as_uuid().as_bytes())));
            lanes.slots.push(index);
        }
        let closed = lanes.core.decide(lanes.origin.elapsed(), learning_waiting);
        // a verdict since the last save: the winner (or a retirement) is kept now, never only at a stop a crash skips.
        // cold: a verdict comes after many settled trials, a handful in an hour
        if lanes.core.verdicts() != lanes.kept_verdicts && !lanes.retrying {
            lanes.retrying = true; // one attempt here; a failure is retried at turn ends, never at every step
            lanes.save();
            lanes.retrying = lanes.unkept();
        }
        let step = match closed {
            Closed::Decided(step) => step,
            Closed::Undecided => {
                lanes.rows = None;
                return running.or_else(|| lanes.slots.first().copied());
            }
        };
        lanes.rows = step.rows;
        match step.action {
            lane::Action::Switch(slot) => lanes.slots.get(slot).copied(),
            lane::Action::Continue => running,
            // the driver batches every bound decoder with the lead itself (batch_step.rs), so this steps the first ready
            // mind; sage's `Batch` goes with its own deletion
            lane::Action::Idle | lane::Action::Batch(_) => lanes.slots.first().copied(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the lane offered the wrong turn as running: the mind on the Core is her oldest turn, once it
    // has begun; nobody runs with nobody on the Core or with her turn not begun.
    #[test]
    fn the_running_turn_is_the_begun_turn_of_the_mind_on_the_core() {
        let (aiko, aris) = (PersonaId(uuid::Uuid::from_u128(1)), PersonaId(uuid::Uuid::from_u128(2)));
        // Aris waits, Aiko is mid-generation: Aiko's turn runs, wherever it sits in the queue
        assert_eq!(on_core(Some(aiko), [(aris, false), (aiko, true)].into_iter()), Some(1));
        // her oldest turn only: a later turn of hers is not the one that holds
        assert_eq!(on_core(Some(aiko), [(aiko, true), (aris, false), (aiko, false)].into_iter()), Some(0));
        // the mind on the Core has not begun her turn: the Core is free and the lane chooses
        assert_eq!(on_core(Some(aiko), [(aris, false), (aiko, false)].into_iter()), None);
        // her generation ended (her turn is gone) or nobody is on the Core: free
        assert_eq!(on_core(Some(aiko), [(aris, false)].into_iter()), None);
        assert_eq!(on_core(None, [(aris, false), (aiko, false)].into_iter()), None);
    }

    // what this catches: who gives up her stream read from a picture the lane never had. A mind decoding read as idle
    // leaves first and the batch loses her; an idle mind read as at work keeps a stream no step uses (the M5,
    // 2026-12-25 02:37-02:52Z: four idle minds on four of five streams, the four at work trading the fifth).
    #[test]
    fn a_minds_next_step_is_what_the_lane_last_saw_of_her() {
        let capture = super::super::super::lane_capture::LaneCapture::none();
        let mut lanes = Lanes::new("cost-model", &capture).expect("test: the algorithm exists"); // expect: the test's own precondition
        let [decoding, prefilling, leading, idle, never] = [1, 2, 3, 4, 5].map(|n| PersonaId(uuid::Uuid::from_u128(n)));
        let seen = |mind, phase| Seen { mind, urgency: continuum_sage::component::Urgency::Want, waited: Duration::ZERO, deadline: None, phase, held: Duration::ZERO };
        // the idle mind stepped once, two frames ago
        lanes.observe(Observation::Stepped { mind: idle, took: Duration::from_millis(1), tokens: 1, at: 0, prefill: false, switched: false });
        lanes.observe(Observation::Stepped { mind: decoding, took: Duration::from_millis(1), tokens: 1, at: 0, prefill: false, switched: false });
        lanes.observe(Observation::Stepped { mind: decoding, took: Duration::from_millis(1), tokens: 1, at: 1, prefill: false, switched: false });
        lanes.core.begin(None);
        lanes.core.offer(seen(leading, lane::Phase::Prefill { remaining: 9, at: 3 }), true);
        lanes.core.offer(seen(decoding, lane::Phase::Decode), false);
        lanes.core.offer(seen(prefilling, lane::Phase::Prefill { remaining: 12, at: 12 }), false);
        assert_eq!(lanes.next_step(decoding).0, NextStep::EveryStep);
        assert_eq!(lanes.next_step(prefilling).0, NextStep::WhenLed, "a turn not begun, or prefilling beside the lead");
        assert_eq!(lanes.next_step(leading).0, NextStep::WhenLed, "the mind on the Core mid-prefill");
        assert_eq!(lanes.next_step(idle), (NextStep::NoTurn, Measured::Value(2)), "no turn offered: her frames unserved are the history's");
        assert_eq!(lanes.next_step(never), (NextStep::NoTurn, Measured::Unmeasured), "a mind that never stepped here");
        assert!(NextStep::NoTurn < NextStep::WhenLed && NextStep::WhenLed < NextStep::EveryStep, "farthest first");
    }

    // what this catches: the lane's learned state not keeping the saved-state contract (absent, matched,
    // another model's state, corrupt), so a restart would resume what was learned on another model.
    #[test]
    fn the_learned_lane_keeps_every_saved_state_outcome() {
        let dir = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let live = LaneContract { algorithm: "cost-model".to_owned(), model: "qwen3.6-35b-a3b".to_owned(), streams: ONE_STREAM };
        // another algorithm's state: what it learned is not this one's
        let other = LaneContract { algorithm: "linear-ucb".to_owned(), model: "qwen3.6-35b-a3b".to_owned(), streams: ONE_STREAM };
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
}
