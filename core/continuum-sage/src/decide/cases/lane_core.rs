//! The lane's decision path, one owner for the live Core and every replay of it (Joel, 2026-12-02: "centralized logic
//! and encapsulation of state"; a replay world that copied the driver's path would judge a lane that never ships).
//! Each step: the executor offers the minds it holds (the running one and the ready ones, their own facts), the history
//! fills each one's measurements, the last decision closes with its outcome, the background class's account is kept,
//! the lane's algorithm decides, and a prefill step is sized by the chunk race at the calibrated margin.
//! Time is a `Duration` since the executor's origin, so a live clock and a simulated one drive the same code.
//! hot-path: the lane decides at every Core step.

use std::num::NonZeroU32;
use std::time::Duration;

use super::chunk;
use super::lane::{self, Action, Lane, Phase, Seen, Situation, SLOTS};
use super::lane_history::{LaneHistory, Observation, Views};
use crate::decide::{Calibration, ChunkAsk, DecisionId, Decided, Decider, Ewma, Fraction, Known, Margin, Measured, Rising};

/// The decision awaiting its outcome: its id, when it was made, the tokens the mind it stepped had left in her phase
/// then, and whether that mind was background work.
struct Open {
    id: DecisionId,
    at: Duration,
    /// What the mind it stepped had left; `None` when a batch or idle stepped no one mind.
    left: Option<Known<u64>>,
    background: bool,
    /// The cost model of the prefill chunk it stepped, when her costs were measured: what the chunk calibration is
    /// taught against once the step's engine time is known.
    cost: Option<Rising<Duration>>,
    /// The chunk-sizing decision its step was sized by, and the room it was sized for.
    sized: Option<(DecisionId, Duration)>,
}

/// What the lane chose for the next step, and how many tokens a prefill step of it may move.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub action: Action,
    pub tokens: u64,
    /// The decision offered a batch (the executor books what was offered against what was chosen).
    pub batch_offered: bool,
}

/// What became of a step the lane decided: what the executor read when it closed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Closed {
    /// The lane answered no action (it never defers, and every decision closes at the next one, so this is counted,
    /// never a stall): the executor steps its oldest turn.
    Undecided,
    Decided(Step),
}


/// What one learning job did with the Core, as its driver measured it. A job is not one kind of work: a
/// seated lesson prefills its context on its own stream in slices, then takes the optimizer's step, and
/// load, release and checkpoint are control work with neither (Astra, 2026-12-11: one mean over all of
/// them is no cost for any of them).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Learned {
    /// The whole job on the engine thread.
    pub took: Duration,
    /// The lesson context it prefilled, when it prefilled one.
    pub prefill: Option<Prefilled>,
    /// The optimizer's step, when it took one.
    pub optimizer: Option<Duration>,
}

impl Learned {
    /// The job's time that was neither prefill nor the optimizer: binding, loading, releasing, saving.
    pub fn control(&self) -> Duration {
        self.took.saturating_sub(self.prefill.map_or(Duration::ZERO, |prefill| prefill.took)).saturating_sub(self.optimizer.unwrap_or(Duration::ZERO)) // map_or, unwrap_or: work it did not do took no time
    }
}

/// One slice of a lesson's context prefill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefilled {
    /// Prompt rows this slice advanced the lesson's stream.
    pub rows: u64,
    /// Prompt rows the stream still lacks before the lesson can learn.
    pub remaining: u64,
    pub took: Duration,
}

/// The cost of advancing a lesson's stream. A checkpoint or an optimizer step
/// occupies the Core but teaches nothing about the price of a prompt row.
#[derive(Default)]
struct LessonRows {
    per_row: Option<Duration>,
}

impl LessonRows {
    fn observe(&mut self, job: Learned) {
        let Some(slice) = job.prefill else { return };
        if slice.rows != 0 && !slice.took.is_zero() {
            self.per_row = Some(slice.took.div_f64(slice.rows as f64).max(Duration::from_nanos(1)));
        }
    }

    fn within(&self, room: Option<Duration>) -> NonZeroU32 {
        use crate::decide::{Fits, Linear};
        let Some(room) = room else { return NonZeroU32::MAX };
        // One row measures a cold stream and is the minimum progress once admitted.
        let Some(per_unit) = self.per_row else { return NonZeroU32::MIN };
        let cost = Linear { fixed: Duration::ZERO, per_unit };
        match cost.within(room, 1.0, NonZeroU32::MAX.into()) {
            Fits::Whole(rows) | Fits::Part(rows) => NonZeroU32::try_from(rows).unwrap_or(NonZeroU32::MAX), // bounded above by the u32 request
            Fits::None => NonZeroU32::MIN,
        }
    }
}


/// The lane on one Core: its algorithm's decider, the history it reads, the chunk sizing race and its calibration, and
/// the situation refilled in place at every step (no allocation past its high-water mark).
pub struct LaneCore<K: Copy + std::fmt::Debug + PartialEq + Send + 'static> {
    decider: Decider<Lane<K>>,
    history: LaneHistory<K>,
    situation: Situation<K>,
    open: Option<Open>,
    /// Tokens the Core moved since the open decision: its outcome's throughput.
    moved: u64,
    /// Of the time since the open decision, what bringing a mind in took.
    switching: Duration,
    /// Her learning jobs' Core time, a job: the background class's cost of one.
    learning_job: Ewma,
    lesson_rows: LessonRows,
    /// Core time learning jobs took since the last decision: the background class's service.
    learning_served: Duration,
    /// One learning job is owed at the next generation boundary.
    learning_owed: bool,
    /// Jobs waiting when this step was offered. Never carried across a restart.
    queued_at_step: usize,
    chunk: Calibration,
    sizing: Decider<chunk::Chunk>,
}

impl<K: Copy + std::fmt::Debug + PartialEq + Send + 'static> LaneCore<K> {
    /// The lane deciding with `decider`, sizing prefill chunks with `sizing` (each built by its owner, which may
    /// capture them).
    pub fn new(decider: Decider<Lane<K>>, sizing: Decider<chunk::Chunk>) -> Self {
        Self {
            decider,
            history: LaneHistory::new(Views::default()),
            situation: Situation { running: None, ready: Vec::with_capacity(SLOTS), batch_width: 1, background_owed: false }, // cold: built once; refilled in place
            open: None,
            moved: 0,
            switching: Duration::ZERO,
            learning_job: Ewma::new(Fraction::QUARTER),
            lesson_rows: LessonRows::default(),
            learning_served: Duration::ZERO,
            learning_owed: false,
            queued_at_step: 0,
            chunk: Calibration::new(chunk::CALIBRATION),
            sizing,
        }
    }

    /// Everything the lane learned on this Core, one state: its algorithm's, the chunk race's and its history's, each a
    /// length-prefixed part, so a part refused at load starts fresh while the others resume.
    pub fn save(&self, into: &mut Vec<u8>) {
        part(into, |into| self.decider.save(into));
        part(into, |into| self.sizing.save(into));
        part(into, |into| self.history.save(into));
        part(into, |into| self.chunk.save(into));
    }

    /// How many verdicts its algorithm and its chunk race have reached: when this changes, a winner changed or a
    /// challenger retired, and the owner keeps what was learned (`save`) before anything can lose it.
    pub fn verdicts(&self) -> u64 {
        self.decider.verdicts() + self.sizing.verdicts()
    }

    /// What `save` wrote: each part loaded, or refused and left as it was.
    pub fn load(&mut self, from: &[u8]) -> Loaded {
        let (decider, rest) = take_part(from);
        let (sizing, rest) = take_part(rest);
        let (history, rest) = take_part(rest);
        let (calibration, rest) = take_part(rest);
        let truncated = |algorithm| Err(crate::decide::Refused::State { algorithm, bytes: from.len() });
        Loaded {
            decider: decider.map_or_else(|| truncated("lane"), |bytes| self.decider.load(bytes)),
            sizing: sizing.map_or_else(|| truncated(chunk::RACE), |bytes| self.sizing.load(bytes)),
            history: history.map_or_else(|| truncated("lane-history"), |bytes| self.history.load(bytes)),
            // empty: a state saved before the calibration was kept, which starts it cold
            calibration: match calibration {
                Some([]) => Ok(()),
                Some(bytes) if self.chunk.load(bytes) => Ok(()),
                Some(_) | None => truncated("chunk-calibration"),
            },
            trailing: rest.len(),
        }
    }

    pub fn decider(&self) -> &Decider<Lane<K>> {
        &self.decider
    }

    pub fn decider_mut(&mut self) -> &mut Decider<Lane<K>> {
        &mut self.decider
    }

    /// Steps this Core has taken in this incarnation (`LaneHistory::frame`): the engine's frame, counted once, here.
    pub fn frame(&self) -> u64 {
        self.history.frame()
    }

    /// Frames since `mind` last stepped (`LaneHistory::unserved`).
    pub fn unserved(&self, mind: &K) -> Measured<u64> {
        self.history.unserved(mind)
    }

    pub fn situation(&self) -> &Situation<K> {
        &self.situation
    }

    /// A batch is as wide as the streams the Core's context binds at once.
    pub fn batch_up_to(&mut self, streams: std::num::NonZeroU32) {
        self.situation.batch_width = streams.get();
    }

    /// Whether one learning job may run at the next generation boundary.
    pub fn learning_owed(&self) -> bool {
        self.learning_owed
    }

    /// The next lesson slice shares the wait budget of every bounded turn,
    /// including the running mind, since the lesson advances none of them.
    pub fn learning_rows(&self) -> NonZeroU32 {
        self.lesson_rows.within(lane::room(&self.situation, None))
    }

    /// Learning inside a generation charges service but consumes no queued job.
    pub fn learned_in_work(&mut self, added: Duration) {
        self.learning_served += added;
    }

    /// A learning job ran: the background class's service, and its measured cost a job. `job` says what the
    /// time went to (a lesson's context prefill and the rows it has left, the optimizer's step, the rest control).
    pub fn learned(&mut self, job: Learned) {
        // The driver checks again before it asks the lane for another decision.
        self.learning_owed = false;
        self.queued_at_step = 0;
        self.lesson_rows.observe(job);
        self.learning_served += job.took;
        self.learning_job.observe(job.took.as_secs_f64());
    }

    /// What the executor measured.
    pub fn observe(&mut self, observation: Observation<K>) {
        match observation {
            Observation::Stepped { tokens, .. } => self.moved += tokens,
            // Growth alone cannot detect a steady backlog. A completed generation
            // gives one waiting job a slice. Several completions coalesce, and
            // the driver still owns the boundary and checks the live queue.
            Observation::TurnEnded { .. } if self.queued_at_step > 0 && !self.learning_owed => {
                self.learning_owed = true;
                continuum_base::probe!(class = "persona.lane.learning_boundary", waiting_jobs = self.queued_at_step as u64,
                    "a completed turn yielded a slice to a waiting lesson");
            }
            Observation::SwitchedIn { took, .. } => self.switching += took,
            _ => {}
        }
        self.history.observe(observation);
    }

    /// A new step's offer begins: no mind offered yet.
    pub fn begin(&mut self) {
        self.situation.ready.clear();
        self.situation.running = None;
    }

    /// Offer a mind by her facts (her history answers her costs): the running one, or the next ready slot. `false`
    /// when every slot is taken and she is not offered.
    pub fn offer(&mut self, seen: Seen<K>, running: bool) -> bool {
        let mind = self.history.mind(seen, Fraction::HALF);
        if running {
            self.situation.running = Some(mind);
            return true;
        }
        if self.situation.ready.len() >= SLOTS {
            return false;
        }
        self.situation.ready.push(mind);
        true
    }

    /// How many tokens the mind already on the Core may move in her next step: she holds the Core to her
    /// generation's end, so no one else's room bounds it ([`lane::alone`]): the whole batch once the Core is measured
    /// (her history answers her costs), else one token, which measures it.
    pub fn held_tokens(&self, seen: Seen<K>, most: std::num::NonZeroU64) -> u64 {
        lane::alone(&self.history.mind(seen, Fraction::HALF), most)
    }

    /// Close the last decision with what it measured, keep the background account, decide the next step, and size a
    /// prefill step of it: at `now`, a step moving at most `most` tokens, with `learning_waiting` learning jobs queued.
    pub fn decide(&mut self, now: Duration, most: std::num::NonZeroU64, learning_waiting: usize) -> Closed {
        let mut served_background = Duration::ZERO;
        if let Some(Open { id, at, left, background, cost, sized }) = self.open.take() {
            let worst = self.situation.ready.iter().filter_map(|mind| mind.deadline.map(|bound| (mind.waited, bound))).max_by_key(|&(waited, _)| waited);
            let waited = match worst {
                Some((wait, bound)) => lane::Waited::Bounded { wait, bound },
                None => lane::Waited::Nobody,
            };
            let moved = std::mem::take(&mut self.moved);
            let engine = now.saturating_sub(at);
            if background {
                served_background = engine;
            }
            let switching = std::mem::take(&mut self.switching);
            if let (Some(cost), true) = (cost, moved > 0) {
                calibrate(&mut self.chunk, cost.cost(moved), engine.saturating_sub(switching));
            }
            if let Some((sizing, room)) = sized {
                if self.sizing.outcome(sizing, chunk::Outcome { room, took: engine.saturating_sub(switching), moved }).is_none() {
                    continuum_base::probe!(class = "persona.lane.chunk_unclosed", decision = sizing.0, "a chunk-sizing decision closed nothing");
                }
            }
            let outcome = lane::Outcome { tokens: Measured::Value(moved), engine, waited, switching, served: match left { Some(left) => lane::served(moved, left), None => Measured::Unmeasured } };
            if self.decider.outcome(id, outcome).is_none() {
                continuum_base::probe!(class = "persona.lane.outcome_unclosed", decision = id.0, "a lane decision closed nothing");
            }
        }
        // the background class: dreams' predicted remaining Core time and the learning jobs waiting at their measured
        // cost a job; served, what each took since the last decision
        let job = self.learning_job.mean().value().and_then(|secs| Duration::try_from_secs_f64(secs).ok());
        let learning_backlog = job.map_or(Duration::ZERO, |job| job.mul_f64(learning_waiting as f64)); // map_or: a job not yet measured is a cost not yet seen
        let situation = &mut self.situation;
        let dreams: Duration = situation.running.iter().chain(situation.ready.iter()).filter(|mind| mind.deadline.is_none()).filter_map(|mind| mind.remaining.measured().zip(mind.step.measured()).map(|(left, step)| step.mul_f64(left as f64))).sum();
        served_background += std::mem::take(&mut self.learning_served);
        situation.background_owed = self.history.background(dreams + learning_backlog, served_background);
        // The driver can spend a grant only between generations. Keep it across
        // decisions until then. The mean job prices backlog, not admission: a
        // lesson can yield after the rows that fit even when a whole job cannot.
        let owed = learning_waiting > 0 && (self.learning_owed || situation.background_owed || job.is_none());
        if owed && !self.learning_owed && !(situation.ready.is_empty() && situation.running.is_none()) {
            continuum_base::probe!(class = "persona.lane.learning_owed", waiting_jobs = learning_waiting as u64, backlog_ms = (dreams + learning_backlog).as_millis() as u64,
                job_ms = ?job.map(|job| job.as_millis()), "learning is owed a step while turns wait: its queue would grow"); // job_ms: None until a job is measured
        }
        self.learning_owed = owed;
        self.queued_at_step = learning_waiting;
        let (id, action) = match self.decider.decide(&self.situation, &[]) {
            Decided::Act(id, action) => (id, action),
            Decided::Defer(..) | Decided::Full { .. } => {
                continuum_base::probe!(class = "persona.lane.undecided", "the lane answered no action: the oldest turn steps");
                return Closed::Undecided;
            }
        };
        let batch_offered = self.decider.admissible().iter().any(|offered| matches!(offered, Action::Batch(_)));
        let stepped = match action {
            Action::Continue => self.situation.running.as_ref(),
            Action::Switch(slot) => self.situation.ready.get(usize::from(slot)),
            Action::Batch(_) | Action::Idle => None,
        };
        // her chunk is sized by the race when her costs are measured and others wait on her; otherwise the whole batch
        // with no one waiting, or one token when nothing is measured yet, which measures her (`lane::step_tokens`)
        let mut sized = None;
        let mut tokens = most.get();
        if let Some(mind) = stepped {
            tokens = match (lane::chunk_cost(mind), lane::step_room(&self.situation, &mind.mind)) {
                (Some(cost), Some(room)) => {
                    let calibrated = match self.chunk.margin() {
                        Margin::Warm { ratio, .. } => Some(ratio),
                        Margin::Cold { .. } | Margin::None => None,
                    };
                    let chunk = chunk::Situation { room, fixed: cost.fixed, per_token: cost.per_unit, depth: cost.depth, most, calibrated };
                    match self.sizing.decide(&chunk, &[]) {
                        Decided::Act(decision, action) => {
                            sized = Some((decision, room));
                            // sized by her measured curve over chunk sizes (`ChunkCurve::choose`): the line prices a
                            // big chunk at depth ~10x too dear and the room alone fits the regime that reads her whole
                            // cache per token (the M5, 2026-12-03: 10-17-token chunks at 120-167k, 43 ms a token)
                            let (at, left) = match mind.phase {
                                Phase::Prefill { at, remaining } => (at, remaining),
                                Phase::Decode => (0, most.get()),
                            };
                            match self.history.chunk(&mind.mind, ChunkAsk { room, at, margin: chunk.margin(action).factor(), most: most.get(), remaining: left }) {
                                Some(tokens) => tokens,
                                None => 1, // nothing priced yet: the lane's minimum quantum, which measures her
                            }
                        }
                        Decided::Defer(..) | Decided::Full { .. } => lane::step_tokens(&self.situation, mind, most, Margin::None),
                    }
                }
                (None, _) | (_, None) => lane::step_tokens(&self.situation, mind, most, Margin::None),
            };
        }
        self.open = Some(Open { id, at: now, left: stepped.map(|mind| mind.remaining), background: stepped.is_some_and(|mind| mind.deadline.is_none()), cost: stepped.and_then(lane::chunk_cost), sized });
        Closed::Decided(Step { action, tokens, batch_offered })
    }
}

/// What a lane's saved state resumed: each part, loaded or refused (that part starts fresh), and bytes past the last part.
#[derive(Debug)]
pub struct Loaded {
    pub decider: Result<(), crate::decide::Refused>,
    pub sizing: Result<(), crate::decide::Refused>,
    pub history: Result<(), crate::decide::Refused>,
    pub calibration: Result<(), crate::decide::Refused>,
    pub trailing: usize,
}

/// One part: its length (u64, little-endian), then what `write` wrote.
fn part(into: &mut Vec<u8>, write: impl FnOnce(&mut Vec<u8>)) {
    let at = into.len();
    into.extend_from_slice(&[0; 8]);
    write(into);
    let len = (into.len() - at - 8) as u64; // usize to u64: lossless on every target we build
    into[at..at + 8].copy_from_slice(&len.to_le_bytes());
}

/// The next part and what follows it; `None` when the bytes end before it does.
fn take_part(from: &[u8]) -> (Option<&[u8]>, &[u8]) {
    let Some((len, rest)) = from.split_first_chunk::<8>() else { return (None, &[]) };
    match usize::try_from(u64::from_le_bytes(*len)).ok().and_then(|len| rest.split_at_checked(len)) {
        Some((part, rest)) => (Some(part), rest),
        None => (None, &[]),
    }
}

/// A completed prefill step taught the chunk calibration: `predicted` (seconds, its cost model on the tokens it moved)
/// against the engine time it `took`. Said once when the calibration warms.
fn calibrate(chunk: &mut Calibration, predicted: f64, took: Duration) {
    let was = chunk.margin();
    if let Err(unusable) = chunk.observe(predicted, took.as_secs_f64()) {
        continuum_base::probe!(class = "persona.lane.chunk_uncalibrated", unusable = ?unusable, "a prefill step's cost could not teach the chunk calibration");
        return;
    }
    if let (Margin::Cold { .. }, Margin::Warm { ratio, samples }) = (was, chunk.margin()) {
        continuum_base::probe!(class = "persona.lane.chunk_calibrated", ratio = ratio, samples = samples as u64,
            "the chunk calibration is warm: its p95 of actual over predicted step time is known");
    }
}

#[cfg(test)]
mod lesson_row_tests {
    use super::*;

    // A queue can stay nonempty without growing. A shrinking backlog followed by a
    // constant one can leave a seat waiting through completed turns.
    #[test]
    fn a_steady_lesson_queue_gets_one_slice_when_a_turn_finishes() {
        let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
        let sizing = chunk::algorithms().expect("chunk policies").create(chunk::RACE).expect("chunk race");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS), Decider::new(sizing, chunk::DECISIONS));
        let job = Learned { took: Duration::from_millis(900), prefill: None, optimizer: None };
        let turn = Seen { mind: 1, urgency: crate::component::Urgency::Want, waited: Duration::ZERO,
            deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO };
        let warm = 2 * lane::DECISIONS.get() as u64;
        for second in 1..=warm + 4 {
            let waiting = if second <= warm { 8 } else { 1 };
            core.begin();
            assert!(core.offer(turn, false));
            let _ = core.decide(Duration::from_secs(second), std::num::NonZeroU64::MIN, waiting);
            if second <= warm && core.learning_owed() { core.learned(job); }
        }
        assert!(!core.learning_owed());
        core.observe(Observation::TurnEnded { mind: 1, decoded: 128 });
        assert!(core.learning_owed(), "a completed turn must let the waiting lesson advance");
        core.learned_in_work(Duration::from_millis(10));
        assert!(core.learning_owed());
        core.learned(job);
        assert!(!core.learning_owed(), "the driver loops before the next decision");
        core.begin();
        let _ = core.decide(Duration::from_secs(warm + 5), std::num::NonZeroU64::MIN, 0);
        core.observe(Observation::TurnEnded { mind: 1, decoded: 1 });
        assert!(!core.learning_owed(), "no grant banked for a future queue");
    }

    #[test]
    fn an_owed_slice_survives_a_generation_and_is_spent_once() {
        let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
        let sizing = chunk::algorithms().expect("chunk policies").create(chunk::RACE).expect("chunk race");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS), Decider::new(sizing, chunk::DECISIONS));
        let job = Learned {
            took: Duration::from_millis(1863),
            prefill: Some(Prefilled { rows: 2048, remaining: 7000, took: Duration::from_millis(1200) }),
            optimizer: None,
        };
        core.learned(job);
        let turn = Seen { mind: 1, urgency: crate::component::Urgency::Want, waited: Duration::ZERO,
            deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO };
        assert!(core.offer(turn, false));
        let decide = |core: &mut LaneCore<u8>, seconds, waiting| {
            let _ = core.decide(Duration::from_secs(seconds), std::num::NonZeroU64::MIN, waiting);
        };
        decide(&mut core, 1, 8);
        assert!(core.learning_owed(), "a full job costs more than the bound, a slice fits");
        assert_eq!(core.learning_rows().get(), 1706);
        let price = core.learning_job.mean();
        core.learned_in_work(Duration::from_millis(17));
        assert!(core.learning_owed(), "in-work learning took no job off the queue");
        assert_eq!(core.learning_job.mean(), price);
        assert_eq!(core.learning_served, Duration::from_millis(17));
        decide(&mut core, 2, 1);
        assert!(core.learning_owed(), "a shrinking queue cannot lose the pending boundary");
        core.learned(job);
        assert!(!core.learning_owed(), "the driver loops before another lane decision");
        decide(&mut core, 3, 8);
        assert!(core.learning_owed());
        decide(&mut core, 4, 0);
        assert!(!core.learning_owed(), "an empty queue cancels the grant");
    }


    #[test]
    fn only_the_prefill_phase_prices_rows() {
        let mut rows = LessonRows::default();
        let room = Some(Duration::from_secs(1));
        assert_eq!(rows.within(None), NonZeroU32::MAX);
        assert_eq!(rows.within(room), NonZeroU32::MIN);
        let slice = Prefilled { rows: 2048, remaining: 3510, took: Duration::from_millis(1200) };
        rows.observe(Learned { took: Duration::from_millis(5707), prefill: Some(slice), optimizer: None });
        assert_eq!(rows.within(room).get(), 1706);
        rows.observe(Learned { took: Duration::from_secs(8), prefill: None, optimizer: Some(Duration::from_secs(7)) });
        rows.observe(Learned { took: Duration::ZERO, prefill: Some(Prefilled { rows: 0, ..slice }), optimizer: None });
        assert_eq!(rows.within(room).get(), 1706);
        assert_eq!(rows.within(Some(Duration::ZERO)), NonZeroU32::MIN);
        rows.observe(Learned { took: Duration::from_secs(2), prefill: Some(Prefilled { rows: 2000, took: Duration::from_secs(2), ..slice }), optimizer: None });
        assert_eq!(rows.within(room).get(), 1000);
    }
}
