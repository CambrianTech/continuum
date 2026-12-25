//! The lane's decision path, one owner for the live Core and every replay of it (Joel, 2026-12-02: "centralized logic
//! and encapsulation of state"; a replay world that copied the driver's path would judge a lane that never ships).
//! Each step: the executor offers the minds it holds (the running one and the ready ones, their own facts), the history
//! fills each one's measurements, the last decision closes with its outcome, the background class's account is kept,
//! and the lane's algorithm decides. A prefill step is the engine's whole batch, never shrunk for a waiter: a bound
//! decoder rides the same step (the M5, 2026-12-16: chunks sized to waiters' slack ran 64 tokens a step, about half of
//! each step off the GPU, two minds' rebuild at 75 tok/s; Joel: "Large or go home").
//! Time is a `Duration` since the executor's origin, so a live clock and a simulated one drive the same code.
//! hot-path: the lane decides at every Core step.

use std::num::NonZeroU32;
use std::time::Duration;

use super::lane::{self, Action, Lane, Seen, Situation};
use super::lane_history::{LaneHistory, Observation, Views};
use crate::decide::{DecisionId, Decided, Decider, Ewma, Fraction, Known, Measured};

/// The decision awaiting its outcome: its id, when it was made, the tokens the mind it stepped had left in her phase
/// then, and whether that mind was background work.
struct Open {
    id: DecisionId,
    at: Duration,
    /// What the mind it stepped had left; `None` when a batch or idle stepped no one mind.
    left: Option<Known<u64>>,
    background: bool,
}

/// What the lane chose for the next step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub action: Action,
    /// The decision offered a batch (the executor books what was offered against what was chosen).
    pub batch_offered: bool,
    /// The most prompt rows this step may prefill: what a background turn's class is owed, while acts wait. `None`: the
    /// whole batch.
    pub rows: Option<NonZeroU32>,
}

/// The Core time the background class is owed, in seconds: while a turn of it needs the lead and acts are present, it
/// earns an equal member's share of every moment, whoever led it, and pays the measured time of each step it led
/// (earning only while others led is `1 / (acts + 2)` of the Core, not `1 / (acts + 1)`: Codex on #6583 d0022f92). A step longer than was owed leaves it below zero, so its share holds over any window whatever the prices said.
/// Nothing is banked: with no turn waiting, or no act to share the Core with, there is no debt.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Debt(f64);

impl Debt {
    /// `passed`: Core time since the last decision, or since the head began to wait. `led`: a step of the class's took it.
    fn passes(&mut self, waiting: bool, acts: usize, passed: Duration, led: bool) {
        let passed = passed.as_secs_f64();
        let paid = if led { passed } else { 0.0 };
        self.0 = if waiting && acts > 0 { self.0 + passed / (acts + 1) as f64 - paid } else { 0.0 };
    }

    /// What is owed now; nothing while the class is ahead of its share.
    fn owed(self) -> Duration {
        Duration::try_from_secs_f64(self.0).unwrap_or(Duration::ZERO) // unwrap_or: below zero the class has had its share
    }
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


/// The lane on one Core: its algorithm's decider, the history it reads, and the situation refilled in place at every step (no allocation past its high-water mark).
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
    /// What the background turns are owed. Learning jobs keep their own queue and boundary (`learning_owed`).
    debt: Debt,
}

impl<K: Copy + std::fmt::Debug + PartialEq + Send + 'static> LaneCore<K> {
    /// The lane deciding with `decider` (built by its owner, which may capture it).
    pub fn new(decider: Decider<Lane<K>>) -> Self {
        Self {
            decider,
            history: LaneHistory::new(Views::default()),
            situation: Situation { running: None, ready: Vec::new(), batch_width: 1, batch_tokens: 1, background_owed: false }, // cold: built once; refilled in place
            open: None,
            moved: 0,
            switching: Duration::ZERO,
            learning_job: Ewma::new(Fraction::QUARTER),
            lesson_rows: LessonRows::default(),
            learning_served: Duration::ZERO,
            learning_owed: false,
            queued_at_step: 0,
            debt: Debt::default(),
        }
    }

    /// Everything the lane learned on this Core, one state: its algorithm's and its history's, each a length-prefixed
    /// part, so a part refused at load starts fresh while the other resumes.
    pub fn save(&self, into: &mut Vec<u8>) {
        part(into, |into| self.decider.save(into));
        part(into, |into| self.history.save(into));
    }

    /// How many verdicts its algorithm has reached: when this changes, a winner changed or a challenger retired, and
    /// the owner keeps what was learned (`save`) before anything can lose it.
    pub fn verdicts(&self) -> u64 {
        self.decider.verdicts()
    }

    /// What `save` wrote: each part loaded, or refused and left as it was.
    pub fn load(&mut self, from: &[u8]) -> Loaded {
        let (decider, rest) = take_part(from);
        let (history, rest) = take_part(rest);
        let truncated = |algorithm| Err(crate::decide::Refused::State { algorithm, bytes: from.len() });
        Loaded {
            decider: decider.map_or_else(|| truncated("lane"), |bytes| self.decider.load(bytes)),
            history: history.map_or_else(|| truncated("lane-history"), |bytes| self.history.load(bytes)),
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

    /// One engine step carries `tokens` (the engine's batch): what a prefill step moves.
    pub fn batch_carries(&mut self, tokens: std::num::NonZeroU32) {
        self.situation.batch_tokens = tokens.get();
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

    /// Offer a mind by her facts (her history answers her costs): the running one, or the next ready slot.
    pub fn offer(&mut self, seen: Seen<K>, running: bool) {
        let mind = self.history.mind(seen, Fraction::HALF);
        if running {
            self.situation.running = Some(mind);
        } else {
            self.situation.ready.push(mind);
        }
    }

    /// Close the last decision with what it measured, keep the background account, and decide the next step: at
    /// `now`, with `learning_waiting` learning jobs queued.
    pub fn decide(&mut self, now: Duration, learning_waiting: usize) -> Closed {
        let mut served_background = Duration::ZERO;
        let (mut passed, mut led) = (Duration::ZERO, false);
        if let Some(Open { id, at, left, background }) = self.open.take() {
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
            // a step that moved nothing (her bind waited for room) served nobody: the class pays only for progress
            (passed, led) = (engine.saturating_sub(self.learning_served), background && moved > 0);
            let switching = std::mem::take(&mut self.switching);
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
        let growing = self.history.background(dreams + learning_backlog, served_background);
        let acts = situation.running.iter().chain(situation.ready.iter()).filter(|mind| mind.deadline.is_some()).count();
        let head = lane::background_head(situation);
        self.debt.passes(head.is_some(), acts, head.map_or(passed, |(_, mind)| if led { passed } else { passed.min(mind.waited) }), led); // map_or: nobody waits, so nothing is owed whatever passed
        let owed_time = self.debt.owed();
        let sharing = head.zip(NonZeroU32::new(acts as u32)); // usize to u32: minds on one node
        let head_rows = sharing.map(|((at, mind), acts)| (at, owed_time >= lane::background_price(situation, acts, at, mind) && !owed_time.is_zero(), mind.rows_within(owed_time, situation.batch_tokens)));
        situation.background_owed = head_rows.is_some_and(|(_, owed, _)| owed);
        // The driver can spend a grant only between generations. Keep it across
        // decisions until then. The mean job prices backlog, not admission: a
        // lesson can yield after the rows that fit even when a whole job cannot.
        let owed = learning_waiting > 0 && (self.learning_owed || growing || job.is_none());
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
            Action::Switch(slot) => self.situation.ready.get(slot),
            Action::Batch(_) | Action::Idle => None,
        };
        self.open = Some(Open { id, at: now, left: stepped.map(|mind| mind.remaining), background: stepped.is_some_and(|mind| mind.deadline.is_none()) });
        let rows = match (head_rows, action) {
            (Some((lane::Head::Running, _, rows)), Action::Continue) => Some(rows),
            (Some((lane::Head::Ready(at), _, rows)), Action::Switch(slot)) if at == slot => Some(rows),
            _ => None, // an act leads, or no act shares the Core: the whole batch
        };
        Closed::Decided(Step { action, batch_offered, rows })
    }
}

/// What a lane's saved state resumed: each part, loaded or refused (that part starts fresh), and bytes past the last part.
#[derive(Debug)]
pub struct Loaded {
    pub decider: Result<(), crate::decide::Refused>,
    pub history: Result<(), crate::decide::Refused>,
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

#[cfg(test)]
mod lesson_row_tests {
    use super::*;
    use super::lane::Phase;

    // A queue can stay nonempty without growing. A shrinking backlog followed by a
    // constant one can leave a seat waiting through completed turns.
    #[test]
    fn a_steady_lesson_queue_gets_one_slice_when_a_turn_finishes() {
        let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        let job = Learned { took: Duration::from_millis(900), prefill: None, optimizer: None };
        let turn = Seen { mind: 1, urgency: crate::component::Urgency::Want, waited: Duration::ZERO,
            deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO };
        let warm = 2 * lane::DECISIONS.get() as u64;
        for second in 1..=warm + 4 {
            let waiting = if second <= warm { 8 } else { 1 };
            core.begin();
            core.offer(turn, false);
            let _ = core.decide(Duration::from_secs(second), waiting);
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
        let _ = core.decide(Duration::from_secs(warm + 5), 0);
        core.observe(Observation::TurnEnded { mind: 1, decoded: 1 });
        assert!(!core.learning_owed(), "no grant banked for a future queue");
    }

    /// A node whose residents never stop, and what each class got: two acts at Want always decoding (a resident's turn is
    /// 400 tokens, her next begins at once), and `dreams` cold background turns of 5,000 prompt rows and 300 tokens, all
    /// waiting from the start. Every decoding mind rides a decode step, as the driver steps them.
    struct Overload {
        /// Each dream's finish, in admission order.
        finished: Vec<Duration>,
        acts_tokens_a_second: f64,
        /// The longest any act went between two of her tokens, and the 99th percentile of those gaps.
        longest: Duration,
        p99: Duration,
    }

    fn overload(dreams: usize, chunk: (Duration, Duration), horizon: Duration) -> Overload {
        const ACTS: usize = 2;
        let decode = Duration::from_millis(25); // what a simulated decode step costs
        let (fixed, per_row) = chunk;
        let policy = lane::algorithms::<usize>().expect("lane policies").create(lane::SERVING).expect("serving lane"); // expect: the registry's own names
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        core.batch_carries(NonZeroU32::new(2048).expect("a batch")); // expect: a nonzero literal
        let mut now = Duration::ZERO;
        let mut prefill = vec![0u64; ACTS];
        prefill.extend(vec![5_000; dreams]);
        let mut left = vec![400u64; ACTS];
        left.extend(vec![300; dreams]);
        let mut since = vec![Duration::ZERO; ACTS + dreams];
        let mut finished = vec![Duration::ZERO; dreams];
        let (mut on, mut tokens, mut gaps) = (None, 0u64, Vec::new());
        while now < horizon {
            let live: Vec<usize> = (0..ACTS + dreams).filter(|&mind| left[mind] > 0).collect();
            core.begin();
            for &mind in &live {
                let phase = if prefill[mind] == 0 { Phase::Decode } else { Phase::Prefill { remaining: prefill[mind], at: 5_000 - prefill[mind] } };
                let (urgency, deadline) = if mind < ACTS { (crate::component::Urgency::Want, Some(Duration::from_secs(1))) } else { (crate::component::Urgency::Content, None) };
                core.offer(Seen { mind, urgency, waited: now - since[mind], deadline, phase, held: Duration::ZERO }, on == Some(mind));
            }
            let ready: Vec<usize> = live.iter().copied().filter(|&mind| on != Some(mind)).collect();
            let Closed::Decided(step) = core.decide(now, 0) else { panic!("undecided") };
            let lead = match step.action {
                Action::Switch(slot) => ready[slot],
                Action::Continue => on.expect("a mind runs"), // expect: Continue is offered only with one running
                Action::Batch(_) | Action::Idle => ready[0],
            };
            let rows = if prefill[lead] > 0 { prefill[lead].min(step.rows.map_or(2_048, |rows| rows.get().into())) } else { 0 }; // map_or: no limit is the whole batch
            let stepped: Vec<usize> = if rows > 0 { vec![lead] } else { live.iter().copied().filter(|&mind| prefill[mind] == 0).collect() };
            let took = if rows > 0 { fixed + per_row.mul_f64(rows as f64) } else { decode };
            now += took;
            for mind in stepped {
                core.observe(Observation::Stepped { mind, took, tokens: rows.max(1), at: 0, prefill: rows > 0, switched: on != Some(lead) });
                if mind < ACTS {
                    gaps.push(now - since[mind]);
                    tokens += 1;
                }
                since[mind] = now;
                if rows > 0 {
                    prefill[mind] -= rows;
                    continue;
                }
                left[mind] -= 1;
                if left[mind] == 0 {
                    core.observe(Observation::TurnEnded { mind, decoded: 400 });
                    if mind < ACTS { left[mind] = 400 } else { finished[mind - ACTS] = now }
                }
            }
            on = (left[lead] > 0).then_some(lead);
        }
        gaps.sort();
        Overload { finished, acts_tokens_a_second: tokens as f64 / now.as_secs_f64(), longest: gaps[gaps.len() - 1], p99: gaps[gaps.len() * 99 / 100] }
    }

    // what this catches (Codex on #6583 d0022f92): a share other than the one named. Over 10,000 steps of any length the
    // class leads `1 / (acts + 1)` of the Core's time, its overruns are paid back, and a step that moved nothing (her
    // bind waited for room) costs it nothing and keeps what it is owed.
    #[test]
    fn the_background_class_leads_an_equal_share_of_the_core() {
        for acts in [1usize, 2, 4, 8] {
            for (act_ms, dream_ms) in [(25u64, 250u64), (25, 2_300), (400, 100)] {
                let (mut debt, mut led_for, mut total) = (Debt::default(), 0.0, 0.0);
                for _ in 0..10_000 {
                    let led = debt.owed() >= Duration::from_millis(100);
                    let took = Duration::from_millis(if led { dream_ms } else { act_ms });
                    debt.passes(true, acts, took, led);
                    total += took.as_secs_f64();
                    led_for += if led { took.as_secs_f64() } else { 0.0 };
                }
                let (share, named) = (led_for / total, 1.0 / (acts + 1) as f64);
                assert!((share - named).abs() < 0.01, "{acts} acts, steps of {act_ms} and {dream_ms} ms: led {share:.3} of the Core, named {named:.3}");
            }
        }
        let mut debt = Debt::default();
        debt.passes(true, 1, Duration::from_secs(1), false);
        let owed = debt.owed();
        debt.passes(true, 1, Duration::ZERO, false); // the bind waited: nothing moved, nothing led
        assert_eq!(debt.owed(), owed, "an attempt that moved nothing costs nothing");
        debt.passes(false, 1, Duration::from_secs(9), false);
        assert_eq!(debt.owed(), Duration::ZERO, "nothing is banked while no turn waits");
    }

    // what this catches: background turns waiting without limit behind acts (the M5, 2026-12-25 08:12-12:29Z: a dream
    // review waited 15,423 s while 573 turns finished). A cold dream must prefill, so it never rides a decode step, and
    // nothing arrives after it, so its class's queue is steady. Every dream finishes, in the order admitted, and the acts
    // pay the class's equal share of the Core while it prefills: never a whole batch at once.
    #[test]
    fn every_dream_finishes_in_its_turn_while_residents_never_stop() {
        let horizon = Duration::from_secs(600);
        for (fixed, per_row) in [(20, 1_100), (82, 601), (160, 1_100)] {
            let chunk = (Duration::from_millis(fixed), Duration::from_micros(per_row));
            let alone = overload(0, chunk, horizon);
            let beside = overload(3, chunk, horizon);
            println!("fixed {fixed} ms, {per_row} us a row: acts {:.1} -> {:.1} tok/s, gap p99 {:?} -> {:?}, longest {:?}; dreams finished at {:?}",
                alone.acts_tokens_a_second, beside.acts_tokens_a_second, alone.p99, beside.p99, beside.longest, beside.finished);
            assert!(beside.finished.iter().all(|at| !at.is_zero()), "a dream never finished: {:?}", beside.finished);
            assert!(beside.finished.is_sorted(), "admitted first, finished first: {:?}", beside.finished);
            let whole_batch = chunk.0 + chunk.1 * 2_048;
            assert!(beside.longest < whole_batch / 2, "an act waited {:?} for a dream's chunk; a whole batch is {whole_batch:?}", beside.longest);
        }
    }

    #[test]
    fn an_owed_slice_survives_a_generation_and_is_spent_once() {
        let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        let job = Learned {
            took: Duration::from_millis(1863),
            prefill: Some(Prefilled { rows: 2048, remaining: 7000, took: Duration::from_millis(1200) }),
            optimizer: None,
        };
        core.learned(job);
        let turn = Seen { mind: 1, urgency: crate::component::Urgency::Want, waited: Duration::ZERO,
            deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO };
        core.offer(turn, false);
        let decide = |core: &mut LaneCore<u8>, seconds, waiting| {
            let _ = core.decide(Duration::from_secs(seconds), waiting);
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
