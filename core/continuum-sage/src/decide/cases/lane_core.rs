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
use super::lane_history::{LaneHistory, Observation, UnitCost, Views};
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

/// The Core time one background party (the background turns, the learning jobs) is owed, in seconds. Beside `others` it
/// earns an equal member's share of every moment, whoever led it, its own steps included, and pays the measured time of
/// what it ran: `1 / (others + 1)` of the Core over any window (earning only while others led is `1 / (others + 2)`:
/// Codex on #6583 d0022f92). Paid after the fact, so nothing is priced in advance: a step longer than was owed leaves the
/// balance below zero and is earned back before the next. Nothing is banked while it does not wait, and with nobody to
/// share the Core with there is no debt (`LaneCore::rest`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Debt(f64);

impl Debt {
    /// `passed`: Core time since the last decision, or since this party began to wait.
    fn passes(&mut self, waiting: bool, others: usize, passed: Duration) {
        let earned = self.0 + passed.as_secs_f64() / (others + 1) as f64;
        self.0 = match (others, waiting) {
            (0, _) => 0.0,
            (_, true) => earned,
            (_, false) => earned.min(0.0),
        };
    }

    /// It ran for `took`.
    fn pays(&mut self, took: Duration) {
        self.0 -= took.as_secs_f64();
    }

    /// The Core emptied: with nobody to share it with nothing is owed, either way.
    fn rests(&mut self) {
        self.0 = 0.0;
    }

    /// What is owed now; nothing while the party is ahead of its share.
    fn owed(self) -> Duration {
        Duration::try_from_secs_f64(self.0).unwrap_or(Duration::ZERO) // unwrap_or: below zero the party has had its share
    }
}

/// Whether any turn is on the Core for the background parties to share it with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Company {
    Turns,
    Nobody,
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
    /// The walk's units, when the job ran any.
    pub optimizer: Option<UnitsRan>,
}

/// One visit of a lesson's walk: the units it ran on the Core, none of which can be cut short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitsRan {
    /// The units' own time on the Core.
    pub took: Duration,
    /// Reply rows it learned from.
    pub trained: u64,
    /// Rows it decoded again to reach them.
    pub replayed: u64,
    /// The position its rows lie at: the lesson's context before them.
    pub at: u64,
}

/// The rows a lesson's unit learns from at once ([`LaneCore::learning_unit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitRows {
    /// A unit of this many rows: what ends within the visit the lane gives learning, and never less than a row.
    Within(NonZeroU32),
    /// One row alone is priced past the bound acts are held to (a deep context): it learns a row at a time, and says
    /// how long one takes.
    OneRowPast(Duration),
}

impl UnitRows {
    pub fn rows(self) -> NonZeroU32 {
        match self {
            Self::Within(rows) => rows,
            Self::OneRowPast(_) => NonZeroU32::MIN,
        }
    }
}

impl Learned {
    /// The job's time that was neither prefill nor the optimizer: binding, loading, releasing, saving.
    pub fn control(&self) -> Duration {
        self.took.saturating_sub(self.prefill.map_or(Duration::ZERO, |prefill| prefill.took)).saturating_sub(self.optimizer.map_or(Duration::ZERO, |units| units.took)) // map_or, unwrap_or: work it did not do took no time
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
    /// What the background turns are owed.
    dreams: Debt,
    /// What the learning jobs are owed.
    lessons: Debt,
    /// Core time learning jobs took since the last decision: no part of the step it closes.
    learning_served: Duration,
    /// Between the Core emptying (`rest`) and the next decision, what runs is nobody's cost.
    company: Company,
    /// What a learning job takes before it moves a row (binding, loading): what its visit has to be worth.
    learning_starts: Ewma,
    /// Who shares the Core with the learning jobs, at the last decision.
    beside_learning: Option<NonZeroU32>,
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
            dreams: Debt::default(),
            lessons: Debt::default(),
            learning_served: Duration::ZERO,
            company: Company::Nobody,
            learning_starts: Ewma::new(Fraction::QUARTER),
            beside_learning: None,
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

    /// Whether a learning job runs at this step boundary, before the next decision. A mind mid-generation is no reason
    /// to wait: her sampled token is on her turn and her stream stays bound. Waiting for a Core with no generation on it
    /// was waiting for good once several minds decoded in one batch (the M5, 2026-12-25 15:47Z: a seat's load stood in
    /// the queue while eight generations ended beside others).
    pub fn learning_owed(&self) -> bool {
        !self.lessons.owed().is_zero()
    }

    /// The context rows a lesson's visit carries: what the visit is worth beside the turns that wait ([`lane::visit`],
    /// the rule that sizes every stay), at this Core's own prefill cost.
    pub fn learning_rows(&self) -> NonZeroU32 {
        let Some(others) = self.beside_learning else { return NonZeroU32::MAX };
        let cost = self.history.prefill_cost();
        cost.rows_within(self.learning_visit(others, cost.overhead), self.situation.batch_tokens)
    }

    /// How long a learning job's visit is worth beside `others` ([`lane::visit`]) once its start is paid, a visit's
    /// fixed part being `overhead`.
    fn learning_visit(&self, others: NonZeroU32, overhead: Duration) -> Duration {
        let binding = self.learning_starts.mean().value().map_or(Duration::ZERO, Duration::from_secs_f64); // map_or: a start not yet measured is a cost not yet seen
        lane::visit(others, binding + overhead, crate::component::Urgency::act_bound()).saturating_sub(binding)
    }

    /// The reply rows one unit of a lesson's walk learns from, its rows lying at position `at`, never more than `most`
    /// (what its workspace holds). A unit cannot be cut short and a batch of context can, so it is sized before it
    /// starts and the same whoever waits now: an empty Core when it begins says nothing of the seconds it runs (the
    /// M5, 2026-12-26 17:31Z: one unit of 403 rows sized by bytes alone held the Core 104 s). With nobody beside it
    /// the visit is the one a single arriving mind would trade it for.
    pub fn learning_unit(&self, at: u64, most: NonZeroU32) -> UnitRows {
        let others = self.beside_learning.unwrap_or(NonZeroU32::MIN); // unwrap_or: nobody beside it now is priced as the one mind who may arrive while it runs
        let bound = crate::component::Urgency::act_bound();
        let (cost, visit) = match self.history.unit_cost(at) {
            UnitCost::Split(cost) | UnitCost::Prompt(cost) => (cost, self.learning_visit(others, cost.overhead)),
            // The fixed part is inside every row's time, so the visit's own rule would read a switch that costs
            // nothing and size the unit to a row or two, each paying the whole fixed part, and units of one size
            // never say otherwise (the M5, 2026-12-26 19:05Z: 2 rows a unit at 0.45 s, 4 rows a second against 28 at
            // 36 rows). Its time is held to the bound acts are held to: narrower when a unit ran past it, wider
            // when it ended inside it, and the size that differs is what lets the next be fitted.
            UnitCost::Whole(row) => (lane::StepCost { step: row, overhead: Duration::ZERO, depth: 0.0 }, bound),
        };
        let rows = cost.rows_within(visit, most.get());
        match cost.step.measured() {
            Some(row) if rows == NonZeroU32::MIN && cost.overhead + row > bound => UnitRows::OneRowPast(cost.overhead + row),
            _ => UnitRows::Within(rows),
        }
    }

    /// A learning job ran, and `job` says what its time went to: paid at once, so the driver, which asks again before the
    /// next decision, runs another only while one is still owed.
    pub fn learned(&mut self, job: Learned) {
        if self.company == Company::Turns {
            self.lessons.pays(job.took);
        }
        self.learning_served += job.took;
        self.learning_starts.observe(job.control().as_secs_f64());
        if let Some(units) = job.optimizer {
            self.history.units_ran(units);
        }
    }

    /// What the executor measured.
    pub fn observe(&mut self, observation: Observation<K>) {
        match observation {
            Observation::Stepped { tokens, .. } => self.moved += tokens,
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

    /// Close the open decision with what it measured by `now`: the time that passed since it was made.
    fn close(&mut self, now: Duration) -> Duration {
        let Some(Open { id, at, left, background }) = self.open.take() else { return Duration::ZERO };
        let worst = self.situation.ready.iter().filter_map(|mind| mind.deadline.map(|bound| (mind.waited, bound))).max_by_key(|&(waited, _)| waited);
        let waited = match worst {
            Some((wait, bound)) => lane::Waited::Bounded { wait, bound },
            None => lane::Waited::Nobody,
        };
        let moved = std::mem::take(&mut self.moved);
        let passed = now.saturating_sub(at);
        let engine = passed.saturating_sub(self.learning_served);
        // a step that moved nothing (her bind waited for room) served nobody: the class pays only for progress
        if background && moved > 0 {
            self.dreams.pays(engine);
        }
        let switching = std::mem::take(&mut self.switching);
        let outcome = lane::Outcome { tokens: Measured::Value(moved), engine, waited, switching, served: match left { Some(left) => lane::served(moved, left), None => Measured::Unmeasured } };
        if self.decider.outcome(id, outcome).is_none() {
            continuum_base::probe!(class = "persona.lane.outcome_unclosed", decision = id.0, "a lane decision closed nothing");
        }
        passed
    }

    /// No turn is left on the Core at `now`: the last decision closes with what it measured, and with nobody to share
    /// the Core with no party owes or is owed. Until the next decision, what runs is nobody's cost. Only a decision
    /// closed the one before it, and decisions need a turn: a lesson that learned an hour on an idle Core was owed
    /// nothing for the next two hours of turns, and a dream's last step was charged the idle hour after it (Cormac on
    /// #6583 2463326290).
    pub fn rest(&mut self, now: Duration) {
        self.begin();
        self.close(now);
        self.dreams.rests();
        self.lessons.rests();
        self.company = Company::Nobody;
    }

    /// Close the last decision with what it measured, keep the background account, and decide the next step: at
    /// `now`, with `learning_waiting` learning jobs queued.
    pub fn decide(&mut self, now: Duration, learning_waiting: usize) -> Closed {
        let passed = self.close(now);
        self.company = Company::Turns;
        self.learning_served = Duration::ZERO;
        // Who shares the Core: every act, the background turns as one party and the learning jobs as another. Each party is
        // paid an equal member's share of what passed while it waited.
        let situation = &mut self.situation;
        let acts = situation.running.iter().chain(situation.ready.iter()).filter(|mind| mind.deadline.is_some()).count();
        let head = lane::background_head(situation);
        // a learning job earns beside every act, whatever her urgency: `Urgent` is any addressed mind, and addressed
        // minds answer back to back for minutes, so a job that earned nothing beside one never ran (the M5, 2026-12-26
        // 02:21 to 02:36Z: one lesson, no unit in 15 minutes, an Urgent turn on the Core 87% of them)
        let (dreaming, learning) = (head.is_some(), learning_waiting > 0);
        self.lessons.passes(learning, acts + usize::from(dreaming), passed);
        self.beside_learning = NonZeroU32::new((acts + usize::from(dreaming)) as u32); // usize to u32: minds on one node
        self.dreams.passes(dreaming, acts + usize::from(learning), head.map_or(passed, |(_, mind)| passed.min(mind.waited))); // map_or: nobody waits, so what passed only pays back what it overran
        let owed_time = self.dreams.owed();
        let sharing = head.zip(NonZeroU32::new(acts as u32)); // usize to u32: minds on one node
        let head_rows = sharing.map(|((at, mind), acts)| (at, owed_time >= lane::background_price(situation, acts, at, mind) && !owed_time.is_zero(), mind.rows_within(owed_time, situation.batch_tokens)));
        situation.background_owed = head_rows.is_some_and(|(_, owed, _)| owed);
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
mod tests {
    use super::*;
    use super::lane::Phase;

    /// A node whose residents never stop, and what each class got: two acts at Want always decoding (a resident's turn is
    /// 400 tokens, her next begins at once), and `dreams` cold background turns of 5,000 prompt rows and 300 tokens, all
    /// waiting from the start. With `lesson`, a seat learns beside them: each job takes that long, and the next is told the
    /// moment it ends. Every decoding mind rides a decode step, as the driver steps them.
    struct Overload {
        /// Each dream's finish, in admission order.
        finished: Vec<Duration>,
        acts_tokens_a_second: f64,
        /// The share of the Core the seat's jobs took.
        learning: f64,
        /// The longest any act went between two of her tokens, and the 99th percentile of those gaps.
        longest: Duration,
        p99: Duration,
    }

    fn overload(dreams: usize, lesson: Option<Duration>, chunk: (Duration, Duration), horizon: Duration) -> Overload {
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
        let (mut on, mut tokens, mut gaps, mut learning) = (None, 0u64, Vec::new(), Duration::ZERO);
        while now < horizon {
            if let Some(took) = lesson.filter(|_| core.learning_owed()) {
                core.learned(Learned { took, prefill: None, optimizer: Some(UnitsRan { took, trained: 0, replayed: 0, at: 0 }) });
                (now, learning) = (now + took, learning + took);
                continue;
            }
            let live: Vec<usize> = (0..ACTS + dreams).filter(|&mind| left[mind] > 0).collect();
            core.begin();
            for &mind in &live {
                let phase = if prefill[mind] == 0 { Phase::Decode } else { Phase::Prefill { remaining: prefill[mind], at: 5_000 - prefill[mind] } };
                let (urgency, deadline) = if mind < ACTS { (crate::component::Urgency::Want, Some(Duration::from_secs(1))) } else { (crate::component::Urgency::Content, None) };
                core.offer(Seen { mind, urgency, waited: now - since[mind], deadline, phase, held: Duration::ZERO }, on == Some(mind));
            }
            let ready: Vec<usize> = live.iter().copied().filter(|&mind| on != Some(mind)).collect();
            let Closed::Decided(step) = core.decide(now, usize::from(lesson.is_some())) else { panic!("undecided") };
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
        Overload { finished, acts_tokens_a_second: tokens as f64 / now.as_secs_f64(), learning: learning.as_secs_f64() / now.as_secs_f64(), longest: gaps[gaps.len() - 1], p99: gaps[gaps.len() * 99 / 100] }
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
                    debt.passes(true, acts, took);
                    if led { debt.pays(took) }
                    total += took.as_secs_f64();
                    led_for += if led { took.as_secs_f64() } else { 0.0 };
                }
                let (share, named) = (led_for / total, 1.0 / (acts + 1) as f64);
                assert!((share - named).abs() < 0.01, "{acts} acts, steps of {act_ms} and {dream_ms} ms: led {share:.3} of the Core, named {named:.3}");
            }
        }
        let mut debt = Debt::default();
        debt.passes(true, 1, Duration::from_secs(1));
        assert_eq!(debt.owed(), Duration::from_millis(500));
        debt.passes(false, 1, Duration::from_secs(9));
        assert_eq!(debt.owed(), Duration::ZERO, "nothing is banked while none waits");
        debt.pays(Duration::from_secs(4));
        debt.passes(false, 1, Duration::from_secs(4));
        debt.passes(true, 1, Duration::from_secs(4));
        assert_eq!(debt.owed(), Duration::ZERO, "what it overran is still paid back after a pause between two jobs");
        debt.passes(true, 1, Duration::from_secs(1));
        assert_eq!(debt.owed(), Duration::from_millis(500));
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
            let alone = overload(0, None, chunk, horizon);
            let beside = overload(3, None, chunk, horizon);
            println!("fixed {fixed} ms, {per_row} us a row: acts {:.1} -> {:.1} tok/s, gap p99 {:?} -> {:?}, longest {:?}; dreams finished at {:?}",
                alone.acts_tokens_a_second, beside.acts_tokens_a_second, alone.p99, beside.p99, beside.longest, beside.finished);
            assert!(beside.finished.iter().all(|at| !at.is_zero()), "a dream never finished: {:?}", beside.finished);
            assert!(beside.finished.is_sorted(), "admitted first, finished first: {:?}", beside.finished);
            let whole_batch = chunk.0 + chunk.1 * 2_048;
            assert!(beside.longest < whole_batch / 2, "an act waited {:?} for a dream's chunk; a whole batch is {whole_batch:?}", beside.longest);
            // and a seat learning beside them all: every class gets its share, whatever a job takes
            for lesson in [Duration::from_millis(5), Duration::from_millis(1_863), Duration::from_secs(20)] {
                let all = overload(3, Some(lesson), chunk, horizon);
                println!("  a seat's jobs of {lesson:?}: {:.3} of the Core, acts {:.1} tok/s, dreams finished at {:?}", all.learning, all.acts_tokens_a_second, all.finished);
                assert!(all.finished.iter().all(|at| !at.is_zero()), "a dream never finished beside a seat: {:?}", all.finished);
                assert!((0.23..0.37).contains(&all.learning), "one of three members, of four while a dream waits: {:.3}", all.learning);
            }
        }
    }

    // what this catches (the M5, 2026-12-25 15:47Z): a job that waited for a Core with no generation on it, which a batch
    // of minds never is; one told to wait for the next completed turn; and a slice of one row, whatever a visit is worth,
    // because a crowd is always at its bound.
    #[test]
    fn a_learning_job_runs_at_the_next_step_boundary_and_pays_for_itself() {
        let mut core = serving_core();
        let turn = want(1);
        // the Core's prefill as the M5 measured it: 82 ms a chunk and 0.6 ms a row
        for (tokens, at) in [(128, 0), (2_048, 128), (512, 2_176), (1_024, 2_688)] {
            core.observe(Observation::Stepped { mind: 1, took: Duration::from_micros(82_000 + 600 * tokens), tokens, at, prefill: true, switched: false });
        }
        let step = |core: &mut LaneCore<u8>, millis, waiting| stepped(core, turn, millis, waiting);
        step(&mut core, 0, 1);
        assert!(!core.learning_owed(), "nothing has passed yet");
        step(&mut core, 100, 1);
        assert!(core.learning_owed(), "her generation is still running, and the job is owed all the same");
        assert!(core.learning_rows().get() > 128, "a visit's worth of rows with a crowd past its bound: {}", core.learning_rows());
        core.learned(Learned { took: Duration::from_millis(400), prefill: None, optimizer: None });
        assert!(!core.learning_owed(), "one job, then the turns until it is paid back");
        step(&mut core, 600, 1);
        assert!(!core.learning_owed(), "400 ms took, 300 ms earned");
        step(&mut core, 1_000, 1);
        assert!(core.learning_owed(), "earned back");
        step(&mut core, 9_000, 0);
        assert!(!core.learning_owed(), "nothing is banked while no job waits");
    }

    /// A resident's turn at Want, decoding, past her bound.
    fn want(mind: u8) -> Seen<u8> {
        Seen { mind, urgency: crate::component::Urgency::Want, waited: Duration::from_secs(9), deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO }
    }

    fn serving_core() -> LaneCore<u8> {
        let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane"); // expect: the registry's own names
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        core.batch_carries(NonZeroU32::new(2048).expect("a batch")); // expect: a nonzero literal
        core
    }

    /// One decision at `millis` with `turn` running and `waiting` learning jobs queued.
    fn stepped(core: &mut LaneCore<u8>, turn: Seen<u8>, millis: u64, waiting: usize) {
        core.begin();
        core.offer(turn, true);
        core.decide(Duration::from_millis(millis), waiting);
    }

    // what this catches (Cormac on #6583 2463326290): idle time charged as service. A lesson that learned an hour on a
    // Core with no turn was owed nothing for the next two hours of turns, and a dream's last step was charged the idle
    // hour that followed it, because only the next decision closed a step and nothing reset the account when the Core
    // emptied.
    #[test]
    fn an_idle_core_is_nobodys_debt() {
        const HOUR: u64 = 3_600_000;
        let mut core = serving_core();
        stepped(&mut core, want(1), 0, 1);
        stepped(&mut core, want(1), 100, 1);
        assert!(core.learning_owed(), "owed beside her turn");
        core.rest(Duration::from_millis(200));
        assert!(!core.learning_owed(), "nobody to share the Core with: nothing is owed");
        core.learned(Learned { took: Duration::from_millis(HOUR), prefill: None, optimizer: None });
        stepped(&mut core, want(1), HOUR + 200, 1);
        stepped(&mut core, want(1), HOUR + 300, 1);
        assert!(core.learning_owed(), "100 ms beside her turn is owed its half: the idle hour cost nothing");

        // a dream alone on the Core prefills a chunk, the Core empties, and an hour later a resident and the dream are back
        let dream = Seen { mind: 2, urgency: crate::component::Urgency::Content, waited: Duration::from_secs(9), deadline: None, phase: Phase::Prefill { remaining: 4_000, at: 1_000 }, held: Duration::ZERO };
        let mut core = serving_core();
        core.begin();
        core.offer(dream, true);
        core.decide(Duration::ZERO, 0);
        core.observe(Observation::Stepped { mind: 2, took: Duration::from_millis(25), tokens: 64, at: 1_000, prefill: true, switched: false });
        core.rest(Duration::from_millis(25));
        for millis in [HOUR, HOUR + 100] {
            core.begin();
            core.offer(want(1), true);
            core.offer(dream, false);
            core.decide(Duration::from_millis(millis), 0);
        }
        assert!(!core.dreams.owed().is_zero(), "100 ms waiting beside her turn is owed: the idle hour was not the dream's step");
    }

    // what this catches (the M5, 2026-12-26 02:21 to 02:36Z, build e9a0a89200): a class that can be starved. A lesson
    // earned nothing while any turn more urgent than Want was on the Core, and addressed minds answered back to back,
    // so it ran no unit in 15 minutes. Beside every class of company (a turn at Want, an Urgent one, a dream, and all
    // three) a waiting job is owed its member's share of what passed, and pays for what it ran.
    #[test]
    fn a_learning_job_earns_its_share_beside_every_class_of_company() {
        let urgent = Seen { urgency: crate::component::Urgency::Urgent, ..want(2) };
        let dream = Seen { mind: 3, urgency: crate::component::Urgency::Content, waited: Duration::from_secs(9), deadline: None, phase: Phase::Prefill { remaining: 4_000, at: 1_000 }, held: Duration::ZERO };
        let companies: [(&str, &[Seen<u8>], u32); 4] = [("want", &[want(1)], 2), ("urgent", &[urgent], 2), ("a dream beside an urgent turn", &[urgent, dream], 3), ("all", &[urgent, want(1), dream], 4)];
        for (name, company, members) in companies {
            let mut core = serving_core();
            let decide = |core: &mut LaneCore<u8>, millis: u64| {
                core.begin();
                for (at, seen) in company.iter().enumerate() {
                    core.offer(*seen, at == 0);
                }
                core.decide(Duration::from_millis(millis), 1);
            };
            decide(&mut core, 0);
            decide(&mut core, 60_000);
            let share = Duration::from_millis(60_000) / members;
            let owed = core.lessons.owed();
            assert!(owed.abs_diff(share) < Duration::from_millis(1), "beside {name}: a minute owes one member of {members} its share, {owed:?}");
            // it runs a unit longer than it was owed, and earns that back before the next
            core.learned(Learned { took: share * 2, prefill: None, optimizer: None });
            assert!(!core.learning_owed(), "beside {name}: paid past its share, nothing is owed");
            decide(&mut core, 60_000 + 60_000 * u64::from(members));
            assert!(core.learning_owed(), "beside {name}: {members} more minutes earned the overrun back and more");
        }
    }

    // what this catches: units shrinking to a row or two and staying there. The engine sizes a unit once a lesson, so
    // a lesson's units are one size and say nothing of their fixed part; read as free, it sized the next lesson's
    // units at 2 rows, 0.45 s each (the M5 on 71393651ab, 2026-12-26 19:05Z: 86, 36, then 2 rows a unit).
    #[test]
    fn units_of_one_size_a_lesson_settle_near_the_bound_and_never_at_a_row_or_two() {
        let rows = |n: u32| NonZeroU32::new(n).expect("a row count"); // expect: the test's own precondition
        // a unit's seconds by its rows as the M5 ran them that hour (means of 53, 1, 29, 1 and 10 units), a line between
        let ran_in = |n: u32| {
            let live = [(2.0, 0.447), (10.0, 0.834), (36.0, 1.294), (55.0, 2.997), (86.0, 3.522)];
            let n = f64::from(n);
            let at = live.windows(2).find(|pair| n <= pair[1].0).unwrap_or(&live[3..]); // unwrap_or: wider than any that ran is on the last line
            let ((a, took_a), (b, took_b)) = (at[0], at[1]);
            Duration::from_secs_f64((took_a + (n - a) / (b - a) * (took_b - took_a)).max(live[0].1 * n / live[0].0))
        };
        let (context, reply, held) = (11_000u64, 1_000u32, rows(512));
        let bound = crate::component::Urgency::act_bound();
        let lesson = |core: &mut LaneCore<u8>| {
            let unit = core.learning_unit(context, held).rows().get();
            // the odd short unit first, then the lesson's one size
            for n in std::iter::once(reply % unit).filter(|odd| *odd > 0).chain(std::iter::repeat_n(unit, (reply / unit) as usize)) {
                let took = ran_in(n);
                core.learned(Learned { took, prefill: None, optimizer: Some(UnitsRan { took, trained: u64::from(n), replayed: 0, at: context }) });
            }
            unit
        };
        // from where the live node stood: the stuck GPU's one unit, then lessons of 86 and 36 rows
        let mut core = serving_core();
        core.learned(Learned { took: Duration::from_secs(104), prefill: None, optimizer: Some(UnitsRan { took: Duration::from_secs(104), trained: 403, replayed: 0, at: context }) });
        let sizes: Vec<u32> = (0..12).map(|_| lesson(&mut core)).collect();
        let settled = &sizes[6..];
        for unit in settled {
            let took = ran_in(*unit);
            assert!(took >= bound / 2 && took <= bound * 2, "a unit of {unit} rows runs {took:?} against a bound of {bound:?}: {sizes:?}");
        }
        // and from the trap itself: a history of 2-row units alone climbs out
        let mut stuck = serving_core();
        for _ in 0..50 {
            stuck.learned(Learned { took: ran_in(2), prefill: None, optimizer: Some(UnitsRan { took: ran_in(2), trained: 2, replayed: 0, at: context }) });
        }
        let climb: Vec<u32> = (0..8).map(|_| lesson(&mut stuck)).collect();
        assert!(climb[0] > 2 && climb.windows(2).take(3).all(|pair| pair[1] >= pair[0]), "it widens from 2 rows: {climb:?}");
        assert!(ran_in(climb[7]) >= bound / 2, "and reaches units worth their fixed part: {climb:?}");
    }

    // what this catches (the M5, 1b091ba315, 2026-12-26 17:31-17:33Z): a lesson's unit sized by bytes alone. Aiko's
    // first unit learned 403 rows at an 11,520-token context in 103,964 ms with no turn decoded meanwhile. A unit is
    // sized to end within the visit the lane gives learning: its first as wide as a visit of prompt rows, the next
    // from that one size, then from the line through two (a fixed part and a part a row), whoever waits when it
    // starts. And what the 2026-11-26 chunks did is not repeated: sized by a time a row alone, units would shrink
    // toward one row, each paying the fixed part, and the lesson would not end.
    #[test]
    fn a_lessons_unit_ends_within_the_lanes_visit_and_the_lesson_still_ends() {
        let rows = |n: u32| NonZeroU32::new(n).expect("a row count"); // expect: the test's own precondition
        // this Core's prompt rows: 50 ms a chunk, 1.2 ms a row and 1.68 us more for each position of depth: the M5's
        // 20.6 ms a replayed row at 11.5k. Its units: 1.5 s each and 12.5 prompt rows' time a trained row (258 ms there)
        let prompt = |n: u64, at: u64| Duration::from_secs_f64(0.05 + n as f64 * (0.0012 + 1.68e-6 * (at as f64 + n as f64 / 2.0)));
        let unit = |n: u32, at: u64| Duration::from_secs_f64(1.5 + f64::from(n) * 12.5 * (0.0012 + 1.68e-6 * at as f64));
        let measured = || {
            let mut core = serving_core();
            for at in [0u64, 5_000, 11_000, 100_000] {
                for tokens in [61u64, 77, 512, 2_048] {
                    core.observe(Observation::Stepped { mind: 1, took: prompt(tokens, at), tokens, at, prefill: true, switched: false });
                }
            }
            core
        };
        let ran = |core: &mut LaneCore<u8>, trained: u32, at: u64, took: Duration| {
            core.learned(Learned { took, prefill: None, optimizer: Some(UnitsRan { took, trained: u64::from(trained), replayed: 0, at }) });
        };
        let visit = |core: &LaneCore<u8>, at: u64| match core.history.unit_cost(at) {
            UnitCost::Split(cost) | UnitCost::Prompt(cost) => core.learning_visit(NonZeroU32::MIN, cost.overhead),
            UnitCost::Whole(_) => crate::component::Urgency::act_bound(),
        };
        let (context, reply, held) = (11_520u64, 915u32, rows(512));

        // her whole lesson, unit by unit as the lane sizes each
        let mut core = measured();
        assert_eq!(core.beside_learning, None, "nobody is beside learning: an empty Core when a unit starts");
        let (mut left, mut units, mut total, mut longest_priced) = (reply, Vec::new(), Duration::ZERO, Duration::ZERO);
        while left > 0 {
            let n = core.learning_unit(context, held).rows().get().min(left);
            let took = unit(n, context);
            if units.len() >= 2 {
                longest_priced = longest_priced.max(took);
                assert!(took <= visit(&core, context) + Duration::from_millis(300), "unit {} of {n} rows took {took:?} of a {:?} visit", units.len(), visit(&core, context));
            }
            ran(&mut core, n, context, took);
            (left, total) = (left - n, total + took);
            units.push(n);
        }
        // the first is as wide as a visit of prompt rows: never the 512 its bytes allow, and seconds at a trained row's cost
        assert!(units[0] < held.get() && prompt(u64::from(units[0]), context) <= visit(&measured(), context), "the first unit: {} rows", units[0]);
        assert!(unit(units[0], context) < Duration::from_secs(15), "unpriced, it still ends in seconds: {:?}", unit(units[0], context));
        // one size prices the next narrower, and two sizes price the fixed part: units stop shrinking
        assert!(units[1] < units[0], "{:?}", &units[..3]);
        let settled = units[units.len() / 2];
        assert!(settled > 1 && units.len() < reply as usize / 2, "units settled at {settled} rows, {} in all: never a row at a time", units.len());
        // the lesson ends, at no more than twice what its rows and one unit's fixed part take whole
        assert!(total < unit(reply, context) * 2, "{total:?} in {} units against {:?} whole", units.len(), unit(reply, context));
        assert!(longest_priced < Duration::from_secs(10), "no priced unit held the Core {longest_priced:?}");

        // the unit as it ran on the M5 is one size: the next is far narrower than 403, and is the second size
        let mut live = measured();
        ran(&mut live, 403, context, Duration::from_millis(103_964));
        let next = live.learning_unit(context, held).rows();
        assert!(next.get() < 40, "258 ms a row within a visit of seconds: {next}");

        // a visit that only replayed measures no unit
        let before = live.learning_unit(context, held);
        live.learned(Learned { took: Duration::from_millis(8_293), prefill: None, optimizer: Some(UnitsRan { took: Duration::from_millis(8_293), trained: 0, replayed: 403, at: context }) });
        assert_eq!(live.learning_unit(context, held), before, "replay alone prices no trained row");

        // a row that alone runs past the visit is named, never rounded into it
        let mut slow = measured();
        ran(&mut slow, 4, context, Duration::from_secs(400));
        ran(&mut slow, 8, context, Duration::from_secs(800));
        assert!(matches!(slow.learning_unit(context, held), UnitRows::OneRowPast(row) if row > Duration::from_secs(90)), "{:?}", slow.learning_unit(context, held));
    }
}
