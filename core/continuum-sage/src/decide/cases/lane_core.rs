//! The lane's decision path, one owner for the live Core and every replay of it (Joel, 2026-12-02: "centralized logic
//! and encapsulation of state"; a replay world that copied the driver's path would judge a lane that never ships).
//! Each step: the executor offers the minds it holds (the running one and the ready ones, their own facts), the history
//! fills each one's measurements, the last decision closes with its outcome, the background class's account is kept,
//! and the lane's algorithm decides. A prefill step is the engine's whole batch, never shrunk for a waiter: a bound
//! decoder rides the same step (the M5, 2026-12-16: chunks sized to waiters' slack ran 64 tokens a step, about half of
//! each step off the GPU, two minds' rebuild at 75 tok/s; Joel: "Large or go home").
//! Time is a `Duration` since the executor's origin, so a live clock and a simulated one drive the same code.
//! hot-path: the lane decides at every Core step.

use std::num::{NonZeroU32, NonZeroUsize};
use std::time::Duration;

use super::lane::{self, Action, Lane, Seen, Situation};
use super::lane_history::{LaneHistory, Observation, Views};
use super::lesson_unit::{self, Climb, LessonUnit, Ran};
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
    /// The most prompt rows this step may prefill: background credit or a restore competing with bounded peers. `None`: the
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
    /// The units' own time on the Core, every kind of them.
    pub took: Duration,
}

/// A unit of a lesson's walk that trained: what the next one's size is learned from ([`LaneCore::learning_unit`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Trained {
    pub rows: u32,
    pub took: Duration,
    /// The time of the units before it that decoded again to reach its rows: the narrower the units, the more of them a
    /// walk held to a host budget needs, so it is part of what a size costs (Codex on #6616).
    pub again: Duration,
}

/// The unit now training: the decision its size was, and what a prompt row takes at its depth.
struct Sized {
    id: DecisionId,
    row: Duration,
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
    owner: Option<K>,
    history: LaneHistory<K>,
    situation: Situation<K>,
    open: Option<Open>,
    members: Vec<lane::Member<K>>,
    /// Physical participants without an open decision, cumulative for this incarnation.
    unassigned: u64,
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
    /// How many rows a lesson's unit learns at once, and the lesson that size was last decided for.
    unit: Decider<LessonUnit>,
    sized: Option<Sized>,
}

impl<K: Copy + std::fmt::Debug + PartialEq + Send + 'static> LaneCore<K> {
    /// The lane deciding with `decider` (built by its owner, which may capture it).
    pub fn new(decider: Decider<Lane<K>>) -> Self {
        Self {
            decider,
            owner: None,
            history: LaneHistory::new(Views::default()),
            situation: Situation { running: None, ready: Vec::new(), batch_width: 1, batch_tokens: 1, background_owed: false }, // cold: built once; refilled in place
            open: None,
            unassigned: 0,
            members: Vec::new(), // cold: created with the lane, each closed slot returns its buffer on reuse
            moved: 0,
            switching: Duration::ZERO,
            dreams: Debt::default(),
            lessons: Debt::default(),
            learning_served: Duration::ZERO,
            company: Company::Nobody,
            learning_starts: Ewma::new(Fraction::QUARTER),
            beside_learning: None,
            unit: Decider::new(Box::new(Climb::default()), NonZeroUsize::MIN), // cold: built once; one lesson walks at a time
            sized: None,
        }
    }

    /// Everything the lane learned on this Core, one state: its algorithm's, its history's and its lessons' units', each a
    /// length-prefixed part, so a part refused at load starts fresh while the other resumes.
    pub fn save(&self, into: &mut Vec<u8>) {
        part(into, |into| self.decider.save(into));
        part(into, |into| self.history.save(into));
        part(into, |into| self.unit.save(into));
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
        let (unit, rest) = take_part(rest);
        let truncated = |algorithm| Err(crate::decide::Refused::State { algorithm, bytes: from.len() });
        Loaded {
            decider: decider.map_or_else(|| truncated("lane"), |bytes| self.decider.load(bytes)),
            history: history.map_or_else(|| truncated("lane-history"), |bytes| self.history.load(bytes)),
            unit: unit.map_or_else(|| truncated("lesson-unit"), |bytes| self.unit.load(bytes)),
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

    /// What a read costs by depth on this Core (`LaneHistory::depth_cost`): `None` until it is measured.
    pub fn depth_cost(&self) -> Option<crate::decide::DepthCost> {
        self.history.depth_cost()
    }

    /// Seconds this Core takes to write a token (`LaneHistory::write_cost`).
    pub fn write_cost(&self) -> Measured<f64> {
        self.history.write_cost()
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

    /// The rows of one tile of the reply that begins now, its rows lying at position `at`, never more than `most` (what its
    /// workspace holds): its forward and its replay decode a tile a unit, so a tile is a visit of prompt rows.
    pub fn learning_tile(&self, at: u64, most: NonZeroU32) -> NonZeroU32 {
        let prompt = self.history.row_cost(at);
        prompt.rows_within(self.learning_visit(self.beside_unit(), prompt.overhead), most.get())
    }

    /// Who may wait while a unit runs. With nobody beside it, the one mind who may arrive, since a unit cannot be cut short.
    fn beside_unit(&self) -> NonZeroU32 {
        self.beside_learning.unwrap_or(NonZeroU32::MIN) // unwrap_or: nobody beside it now is the one who may arrive
    }

    /// The most reply rows the walk's next unit trains, its rows lying at position `at`, never more than `most` (its tile):
    /// decided by what the units before it took ([`lesson_unit`]). [`Self::trained`] says what came of it.
    pub fn learning_unit(&mut self, at: u64, most: NonZeroU32) -> NonZeroU32 {
        if let Some(Sized { id, row, .. }) = self.sized.take() {
            self.unit.outcome(id, Ran { rows: 0, took: Duration::ZERO, again: Duration::ZERO, row }); // its walk ended before it trained
        }
        // unmeasured prompt rows leave a unit's time nothing to be kept in: one row, until they are
        let Some(row) = self.history.row_cost(at).step.measured().filter(|row| !row.is_zero()) else { return NonZeroU32::MIN };
        let situation = lesson_unit::Situation { most: most.get(), others: self.beside_unit(), row, bound: crate::component::Urgency::act_bound() };
        let Decided::Act(id, rows) = self.unit.decide(&situation, &[]) else { return NonZeroU32::MIN };
        self.sized = Some(Sized { id, row });
        NonZeroU32::new(rows).unwrap_or(NonZeroU32::MIN) // unwrap_or: no size is no rows
    }

    /// The walk's unit trained. The decision closes whatever it trained: a tile's first rows can be fewer than it was
    /// sized for, and one left open would leave every size after it undecided.
    pub fn trained(&mut self, Trained { rows, took, again }: Trained) {
        if let Some(Sized { id, row }) = self.sized.take() {
            self.unit.outcome(id, Ran { rows, took, again, row });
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

    /// One participant in this physical step, including zero progress.
    pub fn member(&mut self, member: lane::Member<K>) {
        if self.open.is_some() {
            self.members.push(member);
        } else {
            self.unassigned += 1;
        }
    }

    pub fn unassigned_members(&self) -> u64 {
        self.unassigned
    }

    /// A new step's offer begins: no mind offered yet.
    pub fn begin(&mut self, owner: Option<K>) {
        self.owner = owner;
        self.situation.ready.clear();
        self.situation.running = None;
    }

    /// Offer a mind by her facts (her history answers her costs): the running one, or the next ready slot.
    pub fn offer(&mut self, seen: Seen<K>, running: bool) {
        self.offer_request(seen, running, None);
    }

    /// Bind the offer to the actual request before its slot can be reused.
    pub fn offer_request(&mut self, seen: Seen<K>, running: bool, request: Option<lane::Request>) {
        let mut mind = self.history.mind_from(seen, Fraction::HALF, self.owner);
        mind.request = request;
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
        let outcome = lane::Outcome { members: std::mem::take(&mut self.members), tokens: Measured::Value(moved), engine, waited, switching, served: match left { Some(left) => lane::served(moved, left), None => Measured::Unmeasured } };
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
        self.begin(None);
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
        let (id, action) = match self.decider.decide_reusing(&self.situation, &[], |mut old| {
            old.members.clear();
            self.members = old.members;
        }) {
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
            // A forced follow-up can use the queue's slack, with one bind's worth
            // of progress even in overload. The executor still respects every seam.
            (_, Action::Continue) if self.situation.batch_width == 1 => stepped
                .filter(|mind| mind.visit == lane::DecodeVisit::SecondDue && matches!(mind.phase, lane::Phase::Prefill { .. }))
                .and_then(|mind| {
                    let room = lane::room(&self.situation, Some(&mind.mind))?;
                    Some(mind.rows_within(room.max(mind.switch_in.value()), self.situation.batch_tokens))
                }),
            _ => None,
        };
        Closed::Decided(Step { action, batch_offered, rows })
    }
}

/// What a lane's saved state resumed: each part, loaded or refused (that part starts fresh), and bytes past the last part.
#[derive(Debug)]
pub struct Loaded {
    pub decider: Result<(), crate::decide::Refused>,
    pub history: Result<(), crate::decide::Refused>,
    pub unit: Result<(), crate::decide::Refused>,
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

    // Only the lead can step. A token taken on her own lead cannot establish service beside another.
    fn single_stream(acts: usize, switch_ms: impl Fn(usize) -> u64, prompts: &[u64]) -> (Vec<usize>, Vec<usize>, Duration) {
        use crate::component::Urgency;
        let policy = lane::algorithms::<usize>().expect("registered policies").create(lane::SERVING).expect("serving policy");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        core.batch_carries(NonZeroU32::new(512).expect("nonzero batch"));
        let mut now = Duration::ZERO;
        let mut since = vec![now; acts + prompts.len()];
        let mut on = None;
        let mut first_decode = false;
        let mut bound_at = now;
        let mut visits = vec![0; since.len()];
        let mut tokens = vec![0; since.len()];
        let mut worst = Duration::ZERO;
        let mut remaining = vec![0; acts];
        remaining.extend_from_slice(prompts);
        while now < Duration::from_secs(60) {
            core.begin(None);
            for (mind, &last) in since.iter().enumerate() {
                let (urgency, deadline) = if mind < acts { (Urgency::Want, Some(Duration::from_secs(1))) } else { (Urgency::Content, None) };
                let phase = match remaining[mind] {
                    0 => Phase::Decode,
                    left => Phase::Prefill { remaining: left, at: prompts[mind - acts] - left },
                };
                let held = if on == Some(mind) { now - bound_at } else { Duration::ZERO };
                core.offer(Seen { mind, urgency, waited: now - last, deadline, phase, held }, on == Some(mind));
            }
            let Closed::Decided(step) = core.decide(now, 0) else { panic!("no decision") };
            let lead = match step.action {
                Action::Switch(slot) => (0..since.len()).filter(|&mind| Some(mind) != on).nth(slot).expect("ready slot"),
                Action::Continue => on.expect("a running mind"),
                _ => panic!("expected one decoder"),
            };
            let switched = on != Some(lead);
            // Every offered decoder stays live throughout this single-lane fixture.
            assert!(!(switched && first_decode), "evicted {on:?} after a single token at {now:?}");
            first_decode = switched && remaining[lead] == 0;
            if switched {
                let switch = Duration::from_millis(switch_ms(lead));
                core.observe(Observation::SwitchedIn { from: None, mind: lead, took: switch });
                now += switch;
                bound_at = now;
                visits[lead] += 1;
            }
            let rows = remaining[lead].min(step.rows.map_or(512, |n| u64::from(n.get())));
            let at = if rows > 0 { prompts[lead - acts] - remaining[lead] } else { 0 };
            let took = Duration::from_millis(if rows == 0 { 25 } else { 20 + rows * 3 });
            core.observe(Observation::Stepped { mind: lead, took, tokens: rows.max(1), at, prefill: rows > 0, switched });
            remaining[lead] -= rows;
            now += took;
            if lead < acts {
                worst = worst.max(now - since[lead]);
            }
            if rows == 0 {
                tokens[lead] += 1;
            }
            since[lead] = now;
            on = Some(lead);
        }
        (visits, tokens, worst)
    }

    // 5090 5d68dbb01df14680, 0/6692. A restore advanced only one prompt row
    // before the next boundary. The charged turn must still get useful service.
    #[test]
    fn a_one_row_restore_buys_one_more_prefill_step() {
        use crate::component::Urgency;
        let policy = lane::algorithms::<usize>().expect("registered policies").create(lane::SERVING).expect("serving policy");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        core.batch_carries(NonZeroU32::new(2048).expect("batch"));
        let ms = Duration::from_millis;
        core.observe(Observation::SwitchedIn { from: None, mind: 2, took: ms(54) });
        core.observe(Observation::Stepped { mind: 2, took: ms(25), tokens: 1, at: 0, prefill: false, switched: false });
        core.observe(Observation::Stepped { mind: 1, took: ms(270), tokens: 1024, at: 15065, prefill: true, switched: false });
        core.observe(Observation::SwitchedIn { from: None, mind: 1, took: ms(122) });
        for (i, expected) in [Action::Continue, Action::Switch(0)].into_iter().enumerate() {
            core.observe(Observation::Stepped { mind: 1, took: ms(24), tokens: 1, at: 16089 + i as u64, prefill: true, switched: i == 0 });
            core.begin(None);
            let seen = Seen { mind: 1, urgency: Urgency::Urgent, waited: Duration::ZERO, deadline: Some(ms(1000)), phase: Phase::Prefill { remaining: 1604 - i as u64, at: 16090 + i as u64 }, held: ms(24 + i as u64 * 24) };
            core.offer(seen, true);
            core.offer(Seen { mind: 2, phase: Phase::Decode, waited: ms(1500), held: Duration::ZERO, ..seen }, false);
            let Closed::Decided(step) = core.decide(ms(146 + i as u64 * 24), 0) else { panic!("no decision") };
            assert_eq!(step.action, expected);
            if i == 0 {
                assert!(step.rows.is_some_and(|rows| (2..2048).contains(&rows.get())), "a waiting peer cannot owe a whole unpriced batch");
            }
        }
    }

    #[test]
    fn first_decode_after_prefill_is_protected_only_until_turn_end() {
        use crate::component::Urgency;
        let policy = lane::algorithms::<usize>().expect("registered policies").create(lane::SERVING).expect("serving policy");
        let mut core = LaneCore::new(Decider::new(policy, lane::DECISIONS));
        let took = Duration::from_millis(25);
        let seen = || Seen { mind: 1, urgency: Urgency::Want, waited: Duration::ZERO, deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: took };
        core.observe(Observation::Stepped { mind: 1, took, tokens: 132, at: 0, prefill: true, switched: true });
        core.observe(Observation::Stepped { mind: 1, took, tokens: 1, at: 132, prefill: false, switched: false });
        core.begin(None);
        core.offer(seen(), true);
        assert_eq!(core.situation().running.as_ref().map(|m| m.visit), Some(lane::DecodeVisit::SecondDue));
        core.observe(Observation::TurnEnded { mind: 1, decoded: 1 });
        core.begin(None);
        assert!(core.situation().running.is_none());
        core.offer(seen(), true);
        assert_eq!(core.situation().running.as_ref().map(|m| m.visit), Some(lane::DecodeVisit::Open));
    }

    #[test]
    fn decode_visit_survives_a_competing_long_prefill() {
        let costs = [288, 251, 30, 165];
        let (visits, tokens, _) = single_stream(2, |i| costs[i], &[0, 10_000]);
        assert!(visits.iter().all(|&n| n > 1));
        assert!(tokens[..3].iter().all(|&n| n > 1));
    }

    #[test]
    fn a_paid_decode_visit_survives_its_first_token() {
        for (acts, switch_ms) in [(1, 160), (2, 80), (3, 20), (2, 3)] {
            let (visits, tokens, worst) = single_stream(acts, |_| switch_ms, &[0]);
            assert!(visits[acts] > 1 && tokens[acts] > visits[acts], "the decoder was evicted after every token");
            assert!(worst <= Duration::from_secs(1), "resident service gap {worst:?}");
        }
    }

    #[test]
    fn alternating_background_prices_do_not_starve_the_cheaper_decoder() {
        // 5090 median switch costs, 2026-12-30 12:55–13:10 UTC.
        let costs = [401, 402, 64, 251];
        let (visits, tokens, worst) = single_stream(2, |i| costs[i], &[0, 0]);
        assert!(visits.iter().zip(&tokens).all(|(&n, &t)| n > 1 && t > n), "{visits:?} {tokens:?}");
        assert!(worst <= Duration::from_secs(2), "service gap {worst:?}");
    }

    #[test]
    fn near_capacity_every_decoder_gets_plain_steps_and_peers_return() {
        // Two bounded turns and a rotating background decoder. At 300 ms
        // three binds and first tokens fit in 1 s, three plain steps do not.
        for ms in [296, 300, 304, 310] {
            let (visits, tokens, worst) = single_stream(2, |_| ms, &[0, 0]);
            for (v, t) in visits.iter().zip(&tokens) {
                assert!(*v > 1 && t > v, "{ms} ms visits {visits:?}, tokens {tokens:?}");
            }
            let circuit = Duration::from_millis(3 * (ms + 25));
            assert!(worst <= Duration::from_secs(1) + circuit, "{ms} ms service gap {worst:?}");
        }
    }

    #[test]
    fn different_bind_costs_do_not_buy_a_late_turn_or_a_single_token() {
        // The four streams on the 5090, 06:14 to 06:29 UTC on 2026-12-29. Replay the
        // median and p95 switch costs separately, with every stream continuously decoding.
        for costs in [[137, 136, 273, 51], [285, 146, 303, 55]] {
            let (visits, tokens, worst) = single_stream(2, |i| costs[i], &[0, 0]);
            assert!(worst <= Duration::from_secs(1), "{costs:?} service gap {worst:?}");
            for i in 2..4 {
                assert!(visits[i] > 1 && tokens[i] > visits[i], "{costs:?} visits {visits:?}, tokens {tokens:?}");
            }
        }
    }

    #[test]
    fn a_round_includes_the_earned_background_decode() {
        // Two residents, each working and watching, plus two background decoders.
        // A one-token circuit of the four alone fits in one second. Including
        // even the cheaper background visit makes that circuit impossible.
        let costs = [301, 127, 307, 97, 55, 245];
        let (visits, tokens, _) = single_stream(4, |i| costs[i], &[0, 0]);
        assert!(visits.iter().all(|&n| n > 1), "visits {visits:?}");
        assert!(tokens.iter().zip(&visits).all(|(&t, &v)| t > v), "tokens {tokens:?}, visits {visits:?}");
    }

    #[test]
    fn a_round_that_cannot_fit_still_pays_every_decoder() {
        // Two return binds alone exhaust the bound. Deferring to whichever resident
        // is closest to it would leave both background decoders waiting indefinitely.
        let costs = [530, 510, 275, 50];
        let (visits, tokens, _) = single_stream(2, |i| costs[i], &[0, 0]);
        assert!(visits.iter().zip(&tokens).all(|(&n, &count)| n > 1 && count > n), "visits {visits:?}, tokens {tokens:?}");
    }

    #[test]
    fn small_reads_make_progress_beside_a_long_consolidation() {
        let (visits, tokens, _) = single_stream(2, |_| 20, &[277_866, 589, 262_388, 753, 25]);
        assert!(visits.iter().all(|&n| n > 0), "never visited: {visits:?}");
        assert!([3, 5, 6].iter().all(|&i| tokens[i] > 0), "small reads never reached decode: {tokens:?}");
        assert_eq!((tokens[2], tokens[4]), (0, 0), "both long reads must still be in progress");
    }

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
                core.learned(Learned { took, prefill: None, optimizer: Some(UnitsRan { took }) });
                (now, learning) = (now + took, learning + took);
                continue;
            }
            let live: Vec<usize> = (0..ACTS + dreams).filter(|&mind| left[mind] > 0).collect();
            core.begin(None);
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

    mod service;

    /// One decision at `millis` with `turn` running and `waiting` learning jobs queued.
    fn stepped(core: &mut LaneCore<u8>, turn: Seen<u8>, millis: u64, waiting: usize) {
        core.begin(None);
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
        core.begin(None);
        core.offer(dream, true);
        core.decide(Duration::ZERO, 0);
        core.observe(Observation::Stepped { mind: 2, took: Duration::from_millis(25), tokens: 64, at: 1_000, prefill: true, switched: false });
        core.rest(Duration::from_millis(25));
        for millis in [HOUR, HOUR + 100] {
            core.begin(None);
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
                core.begin(None);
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

    // what this catches (the M5, 2026-12-26): a unit of 403 rows sized by bytes alone held the Core 104 s; then units of
    // one size a lesson, read as having no fixed part, sized the next lesson's at 2 rows, 4 rows a second against 28.
    // Through the lane itself, with the odd rows a real lesson has: the first unit is as wide as a visit of
    // prompt rows, the size that costs least is found and kept, a restart keeps it, and no unit is ever near that long.
    #[test]
    fn a_lessons_units_find_the_size_that_costs_least_and_a_restart_keeps_it() {
        let held = NonZeroU32::new(512).expect("test: rows"); // expect: the test's own precondition
        let (context, reply) = (11_000u64, 1_000u32);
        let prompt = |n: u64, at: u64| Duration::from_secs_f64(0.05 + n as f64 * (0.0012 + 1.2e-7 * at as f64)); // 2.5 ms a row at 11k
        let measured = || {
            let mut core = serving_core();
            for at in [0u64, 5_000, 11_000, 100_000] {
                for tokens in [61u64, 77, 512, 2_048] {
                    core.observe(Observation::Stepped { mind: 1, took: prompt(tokens, at), tokens, at, prefill: true, switched: false });
                }
            }
            core
        };
        // a lesson of `reply` rows in tiles, each unit as wide as it is told or what is left of its tile
        let lesson = |core: &mut LaneCore<u8>| {
            let tile = core.learning_tile(context, held).get();
            let mut sizes = Vec::new();
            for of in std::iter::once(reply % tile).chain(std::iter::repeat_n(tile, (reply / tile) as usize)) {
                let mut left = of;
                while left > 0 {
                    let rows = core.learning_unit(context, NonZeroU32::new(tile).expect("test: a tile")).get().min(left);
                    let took = Duration::from_secs_f64(lesson_unit::m5(f64::from(rows)));
                    core.trained(Trained { rows, took, again: Duration::ZERO });
                    core.learned(Learned { took, prefill: None, optimizer: Some(UnitsRan { took }) });
                    left -= rows;
                    sizes.push(rows);
                }
            }
            sizes
        };
        let mut core = measured();
        let sizes = lesson(&mut core);
        assert_eq!(sizes[0], 1, "nothing measured: one row, never what a prompt row's cost would say");
        assert!(sizes.iter().all(|&unit| lesson_unit::m5(f64::from(unit)) < 4.0), "none holds the Core as a whole tile did: {sizes:?}");
        let per_row = |sizes: &[u32]| sizes.iter().map(|&unit| lesson_unit::m5(f64::from(unit)).powi(2)).sum::<f64>() / f64::from(sizes.iter().sum::<u32>());
        core.learning_unit(context, held); // sized, and its walk cancelled before it trained: the next is still decided
        let next = lesson(&mut core);
        assert!(next[0] > 1, "{next:?}");
        assert!(per_row(&next) <= per_row(&sizes), "the next lesson begins where this one came to: {next:?} after {sizes:?}");

        let mut state = Vec::new();
        core.save(&mut state);
        let mut again = measured();
        assert!(again.load(&state).unit.is_ok());
        assert!(lesson(&mut again)[0] > 1, "what was learned is served after a restart");
    }
}
