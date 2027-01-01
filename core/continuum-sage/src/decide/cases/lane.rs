//! The lane: who takes the Core's next step (THE-LANE-ON-SAGE.md, "When to switch"). How long a mind
//! keeps the Core is an outcome of these choices, never a parameter: a deep mind whose pages went cold
//! costs more to bring in, and a policy that sees her features finds that out.
//! hot-path: the lane decides at every Core step (THE-LANE-ON-SAGE.md, "The types").
//!
//! It decides at every step, so it allocates nothing past its buffers' high-water mark: actions name ready minds by
//! slot (their index in `ready`) and a batch by its membership rule; a mind's key is `Copy`.

mod member;
pub use member::{Member, Request, StepEnd, StepPhase};

use std::fmt::Debug;
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::time::Duration;

use crate::component::Urgency;

use super::super::measured::{Known, Measured};
use crate::decide::Slack;
use super::super::policy::{Choice, Policy, PolicyId};
use super::super::use_case::{Gate, UseCase, Violation};

/// A ready mind's index in [`Situation::ready`].
pub type Slot = usize;

/// A batch is resolved against the same immutable offer that produced it.
/// Only the stream count limits its membership. Every ready mind can be named.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Batch {
    /// Decoders of the running mind's urgency in offer order.
    Peers,
    /// Serve this decoder first, then fill by pressure, breaking ties by offer order.
    With(Slot),
}

impl Batch {
    /// Materialize the selected slots for replay. The decision path needs only the descriptor.
    pub fn members<'a, K>(self, situation: &Situation<K>, slots: &'a mut Vec<Slot>) -> &'a [Slot] {
        slots.clear();
        let Some(running) = situation.running.as_ref().filter(|m| matches!(m.phase, Phase::Decode)) else { return slots };
        let width = situation.batch_width.saturating_sub(1) as usize;
        let decoders = situation.ready.iter().enumerate().filter(|(_, m)| matches!(m.phase, Phase::Decode));
        match self {
            Self::Peers => slots.extend(decoders.filter(|(_, m)| m.urgency == running.urgency).take(width).map(|(slot, _)| slot)),
            Self::With(first) => {
                if batch_with(situation, first).is_none() {
                    return slots;
                }
                slots.extend(decoders.map(|(slot, _)| slot));
                slots.sort_unstable_by_key(|&slot| (slot != first, situation.ready[slot].pressed(), slot));
                slots.truncate(width);
                slots.sort_unstable();
            }
        }
        slots
    }
}

/// A single row after a rebind, or the first decode of a turn, earns one more runnable step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DecodeVisit {
    Open,
    SecondDue,
}

/// Where her turn stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Phase {
    /// Tokens of her prompt still to prefill, from position `at` (how deep her next chunk starts).
    Prefill { remaining: u64, at: u64 },
    Decode,
}

/// What the executor knows of one mind's turn now: her own facts. The lane's history answers the rest
/// (`LaneHistory::mind`), so no caller builds a cost.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen<K> {
    pub mind: K,
    pub urgency: Urgency,
    /// Ready and waiting for the Core this long.
    pub waited: Duration,
    /// Her wait bound at this urgency (`Urgency::wait_bound`); `None` for background work.
    pub deadline: Option<Duration>,
    pub phase: Phase,
    /// How long she has held the Core, as the engine that binds her records it: zero unless she holds it now.
    pub held: Duration,
}

/// One mind as a lane policy sees her: her facts and the costs her history answered, each a value with its basis
/// ([`Known`]). A learned policy may read more; these are the start.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Mind<K> {
    pub request: Option<Request>,
    pub mind: K,
    pub urgency: Urgency,
    /// Ready and waiting for the Core this long.
    pub waited: Duration,
    /// Her wait bound at this urgency (`Urgency::wait_bound`): before the next step would carry her past
    /// it, the envelope steps her. `None` for background work, whose guarantee is its class's equal share of the Core
    /// (`Situation::background_owed`).
    pub deadline: Option<Duration>,
    pub phase: Phase,
    /// Her KV's depth in bytes, and how much of it is not resident: the block layer's facts, unseen until it reports her.
    pub kv_bytes: Measured<u64>,
    pub cold_bytes: Measured<u64>,
    /// Tokens left in her turn: a prefill's are a fact, a decode's predicted from her turns, else this Core's.
    pub remaining: Known<u64>,
    /// Her step time, and the cost of bringing her in from where she is now.
    pub step: Known<Duration>,
    pub switch_in: Known<Duration>,
    /// Her engine time on the Core since she was last brought in (zero while another mind holds it). A switch away from
    /// her is weighed against it ([`tenure`]).
    pub on_core: Known<Duration>,
    /// The fixed time a step of hers costs whatever its tokens (a prefill chunk's submit and its pass
    /// over her context), apart from `step`, her time a token.
    pub overhead: Known<Duration>,
    /// What each position of depth adds to a prefill token's time, in seconds (`ChunkCost::depth`): her chunk's
    /// tokens cost more the deeper they land. `step` is already her part a token at the chunk's start.
    pub depth: Known<f64>,
    /// Her prefix cache's hit rate: how much of her work reuses what is warm.
    pub prefix_hit: Measured<f64>,
    /// Engine frames since she last stepped (`LaneHistory::frame`, one a step of any mind): her wait on the engine's
    /// own clock, the one number the lane and the block layer's pager age her by. A decision or a move in is not a
    /// step. Unmeasured: she has not stepped in this incarnation.
    pub unserved: Measured<u64>,
    /// No plain step of hers (one that followed no switch) is measured in her phase, so what a switch costs her
    /// beyond its bind (the rebuild her next step pays) cannot be read: a switched step has nothing to be compared
    /// with. Always switched in, she would stay unpriced for good and her switches would read as free.
    pub switch_unpriced: bool,
    pub visit: DecodeVisit,
}

impl<K> Mind<K> {
    /// What is left of her bound once her wait and her switch cost are spent; unbounded when she has no per-item
    /// bound (background work).
    pub fn slack(&self) -> Slack {
        match self.deadline {
            Some(bound) => Slack::Within(bound.saturating_sub(self.waited).saturating_sub(self.switch_in.value())),
            None => Slack::Unbounded,
        }
    }

    /// Who is served next among waiting minds, most pressed first: the least slack, and among minds with the same slack
    /// the longest wait. Slack ends at zero, so every mind past her bound ties on it: ordered by slack alone, the first
    /// in the list was served each time and the last starved (eight minds at 300 ms a switch, simulated 2026-12-17: the
    /// last one's first token came at 925 s).
    pub fn pressed(&self) -> (Slack, std::cmp::Reverse<Duration>) {
        (self.slack(), std::cmp::Reverse(self.waited))
    }

    /// How long her next step takes on a Core whose step carries `batch` tokens: one decoded token, or a whole prefill
    /// chunk. `None` before a step in her phase is measured.
    pub(super) fn next_step(&self, batch: u32) -> Option<Duration> {
        let token = self.step.measured()?;
        let Phase::Prefill { remaining, .. } = self.phase else { return Some(token) };
        let tokens = remaining.min(u64::from(batch)) as f64;
        Some(self.overhead.value() + Duration::from_secs_f64(tokens * (token.as_secs_f64() + self.depth.value() * tokens / 2.0)))
    }

    /// The prompt rows a step of hers moves in `time` ([`StepCost::rows_within`]).
    pub(super) fn rows_within(&self, time: Duration, batch: u32) -> NonZeroU32 {
        StepCost { step: self.step, overhead: self.overhead.value(), depth: self.depth.value() }.rows_within(time, batch)
    }

    /// The time her features are measured against: her bound, or for background work the bound acts
    /// are held to, so every mind's times are on one scale.
    pub fn scale(&self) -> Duration {
        self.deadline.unwrap_or_else(Urgency::act_bound) // unwrap_or_else: background work has no bound of its own, so it is measured on the act bound's scale by design
    }
}

/// What a step costs: its time a token where its chunk starts, its fixed part, and what each position of depth adds to a
/// token's time, in seconds.
#[derive(Debug, Clone, Copy)]
pub(super) struct StepCost {
    pub(super) step: Known<Duration>,
    pub(super) overhead: Duration,
    pub(super) depth: f64,
}

impl StepCost {
    /// The prompt rows a step moves in `time`, at least one and at most `batch`: [`Mind::next_step`] read the other way.
    /// One row before the Core has measured a prefill: that row measures it.
    pub(super) fn rows_within(&self, time: Duration, batch: u32) -> NonZeroU32 {
        let whole = NonZeroU32::new(batch).unwrap_or(NonZeroU32::MIN); // unwrap_or: a step carries at least one row
        let Some(row) = self.step.measured().map(|row| row.as_secs_f64()).filter(|row| *row > 0.0) else { return NonZeroU32::MIN };
        let left = time.saturating_sub(self.overhead).as_secs_f64();
        // depth/2 * rows^2 + row * rows = left
        let depth = self.depth;
        let rows = if depth > 0.0 { ((row * row + 2.0 * depth * left).sqrt() - row) / depth } else { left / row };
        NonZeroU32::new(rows as u32).map_or(NonZeroU32::MIN, |rows| rows.min(whole)) // map_or: less than a row is owed, one is the least that advances
    }
}

/// The Core at a step boundary: who holds it, and who is ready.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation<K> {
    pub running: Option<Mind<K>>,
    pub ready: Vec<Mind<K>>,
    /// The widest batch the Core can step now (1: no batching).
    pub batch_width: u32,
    /// The tokens one engine step carries (its batch): a prefill step moves this many, or what she has left.
    pub batch_tokens: u32,
    /// The background turn served next ([`background_head`]) is owed a step now: the Core time that passed her by has
    /// paid for one worth taking (`lane_core::Debt`).
    pub background_owed: bool,
}

/// The lane's actions: slots and batch descriptors, never owned keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    Continue,
    Switch(Slot),
    /// One step for the running mind and the selected ready decoders.
    Batch(Batch),
    Idle,
}

/// How long a visit to the Core is worth when a mind trades it with `others` and a switch costs `price` on average: the length that costs the
/// `n` of them least, so no quantum is chosen. A switch holds up every one of them for `price`. A pause costs its length
/// weighted by how much of the `bound` it has used, `pause^2 / (2 bound)`, so a short one is nearly free and a long one
/// is dear. Over one round of visits `T`, per unit of service, `(n^2 S + n ((n-1) T + n S)^2 / 2B) / T` is least at
/// `T = sqrt(2 n S B + n^2 S^2) / (n - 1)`. A switch of microseconds leaves a visit of a step or two; a crowd's visit
/// falls toward `S` and never under it, so transitions never take more of the Core than service.
/// The 5090 on 78155e1325, 2026-12-17 09:26Z: two decoding minds, 300 ms a switch, visits of 11 to 13 tokens (~0.37 s),
/// 40 of 40 switches to one forced at the bound and 32 of 40 to the other chosen: ~43% of the Core copying.
pub fn visit(others: NonZeroU32, price: Duration, bound: Duration) -> Duration {
    let (n, s, b) = (f64::from(others.get()) + 1.0, price.as_secs_f64(), bound.as_secs_f64());
    Duration::from_secs_f64((2.0 * n * s * b + n * n * s * s).sqrt() / f64::from(others.get()))
}

/// What a visit of the running mind's is worth while others trade the Core with her.
struct Worth {
    /// In service, what the switch that ends it costs ([`visit`]).
    price: Duration,
    /// The longest step any of the others takes. A step cannot be cut short, so the round is already that long for
    /// each of them, and a visit shorter than it is an unequal part of the round: the M5 on 2050a10ab5, 2026-12-17
    /// 14:30Z, switches by pointer, gave three minds re-reading their contexts ~6.5 s a visit and a mind writing her
    /// reply ~40 ms, one token every ~20 s. `None` before a step of theirs is measured.
    part: Option<Duration>,
    /// How many others trade the Core with her.
    others: NonZeroU32,
}

impl Worth {
    /// What she still owes of her equal part after `held`, in whole steps of hers: none once another step would carry
    /// her further past it than she is short of it, so minds whose steps are alike take one each.
    fn part_left(&self, held: Duration, next: Option<Duration>) -> Duration {
        let Some(part) = self.part else { return Duration::ZERO };
        let left = part.saturating_sub(held);
        if next.is_some_and(|next| left * 2 > next) { left } else { Duration::ZERO }
    }
}

/// What ending the running mind's visit for `waiter` is weighed against:
/// `None` where either mind's cost rests on the initial, nothing to weigh, so the bound decides. Background work has no bound
/// to weigh a pause against: a switch between two dreams is worth its own price in service (rent or buy).
fn worth<K>(situation: &Situation<K>, running: &Mind<K>, waiter: &Mind<K>) -> Option<Worth> {
    let price = waiter.switch_in.measured()?;
    running.on_core.measured()?;
    // A round brings each of them in once, so a visit is weighed against their mean price: one mind cold after a
    // restart is dear once, and is not charged as if every switch of the round cost what hers does.
    let peers = || situation.ready.iter().filter(|mind| mind.urgency == waiter.urgency);
    let others = NonZeroU32::new(peers().count() as u32)?;
    let mean = (running.switch_in.value() + peers().map(|mind| mind.switch_in.value()).sum::<Duration>()) / others.saturating_add(1).get();
    let part = peers().filter_map(|mind| mind.next_step(situation.batch_tokens)).max();
    Some(Worth { price: waiter.deadline.map_or(price, |bound| visit(others, mean, bound)), part, others })
}

/// How much longer the running mind keeps the Core before her wait makes a switch to `waiter` worth its price
/// ([`visit`]), for the deadline's enforcement. The running mind's hold pays for it, and so does the waiter's wait, as
/// the visits she waited through: her wait shared among the minds ahead of her, less the copy that brought the running
/// mind in (a copy serves no one and pays for nothing). The hold alone restarts at every bind, so two resident minds
/// trading the Core by pointer each kept a hold of milliseconds and a mind priced in seconds (cold after a restart) was
/// never paid for: the M5 on 27e7375b71, 2026-12-10 14:44:45-14:45:42Z, two minds alternated for 57 s while two waited
/// to 86.7 s against a 1 s bound. Peers of the same urgency pay for a switch on every tier, including background work.
/// Her equal part of the round ([`Worth::part`]) is earned by her hold alone: their waits are made of it, so a wait
/// would always have paid for it. It starves no one: a hold reaches it, and the most pressed goes next.
/// A higher urgency preempts. `None`: nothing of hers is owed, the bound decides.
pub fn tenure<K>(situation: &Situation<K>, running: &Mind<K>, waiter: &Mind<K>) -> Option<Duration> {
    remaining_tenure(running, waiter, worth(situation, running, waiter).map(|worth| {
        let held = running.on_core.value();
        let waited_through = (waiter.waited / worth.others.get()).saturating_sub(running.switch_in.value());
        worth.price.saturating_sub(held.max(waited_through)).max(worth.part_left(held, running.next_step(situation.batch_tokens)))
    }))
}

/// The same for a switch a policy chooses: earned by the running mind's service alone. Wall time includes the copy that
/// brought her in, and counting it lets one copy pay for the next. The deadline path ([`tenure`]) ages cold waiters.
fn chosen_tenure<K>(situation: &Situation<K>, running: &Mind<K>, waiter: &Mind<K>) -> Option<Duration> {
    remaining_tenure(running, waiter, worth(situation, running, waiter).map(|worth| {
        let held = running.on_core.value();
        worth.price.saturating_sub(held).max(worth.part_left(held, running.next_step(situation.batch_tokens)))
    }))
}

fn remaining_tenure<K>(running: &Mind<K>, waiter: &Mind<K>, owed: Option<Duration>) -> Option<Duration> {
    if waiter.urgency > running.urgency {
        return None;
    }
    // Her switch is priced only against a plain step of hers, so an unpriced mind keeps the Core for one more step:
    // the upward test that lets every switch after it be weighed. Without it a Core whose minds were always switched
    // never learned a switch's rebuild, priced every switch at its pointer bind (the M5, 2026-12-12: binds p50 51 us,
    // 2,773 switches in 4.5 min, about one a token, 29,967 graphs encoded for another mind in one 2,364-token turn).
    // A more urgent waiter (a live call) is never held behind the test.
    if running.switch_unpriced {
        return Some(running.step.value()); // one step of hers is owed
    }
    owed.filter(|owed| !owed.is_zero())
}

/// The longest wait of a ready mind under a bound in a decision's window, or that no such mind waited.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Waited {
    Nobody,
    Bounded { wait: Duration, bound: Duration },
}

impl Waited {
    /// The wait past its bound, when it was carried past.
    pub fn overrun(self) -> Option<(Duration, Duration)> {
        match self {
            Self::Bounded { wait, bound } if wait > bound => Some((wait, bound)),
            Self::Bounded { .. } | Self::Nobody => None,
        }
    }

    /// The wait as a share of its bound; nothing waited is none of it.
    pub fn share(self) -> f64 {
        match self {
            Self::Bounded { wait, bound } => wait.as_secs_f64() / bound.as_secs_f64(),
            Self::Nobody => 0.0,
        }
    }
}

impl<K> Outcome<K> {
    pub fn members(&self) -> &[Member<K>] { &self.members }
}

/// What a decision window measured.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome<K> {
    pub members: Vec<Member<K>>,
    pub tokens: Measured<u64>,
    pub engine: Duration,
    /// The longest any ready mind under a bound waited in the window, against her bound.
    pub waited: Waited,
    /// Of `engine`, the time spent bringing a mind in (zero when no one was): the Core's transition
    /// time, which serves no mind.
    pub switching: Duration,
    /// The share of the stepped mind's remaining phase this decision finished ([`served`]):
    /// `Unmeasured` when no one mind stepped or her remainder was not predicted.
    pub served: Measured<f64>,
}

/// How long the next step may take and still leave every bounded waiter (other than `stepping`) her
/// turn inside her bound: waiters are reached one a step, so a waiter with `k` ahead of her (less slack,
/// or tied and more pressed) is reached after `k` turns, each charged its own measured
/// step and switch. Her room is her slack less those turns; the queue's room is the least of them.
/// `None` when no bounded mind waits. Counting only one step ahead, or the running mind's time a token
/// for a step, let a crowd overrun by a step apiece (the M5, 2026-11-25 21:45 to 21:55Z: 1,005 act
/// violations at p50 1.02 of the bound).
pub fn room<K: PartialEq>(situation: &Situation<K>, stepping: Option<&K>) -> Option<Duration> {
    let waiting = || situation.running.iter().chain(situation.ready.iter()).filter(move |mind| stepping != Some(&mind.mind)).filter_map(|mind| mind.slack().bounded().map(|left| (mind, left)));
    // Slack already subtracts this waiter's own bind. Charge only the
    // visits ahead in the same order used to pick the next waiter.
    waiting()
        .enumerate()
        .map(|(at, (mind, left))| {
            let rank = (mind.pressed(), at);
            let ahead = waiting()
                .enumerate()
                .filter(|(i, (other, _))| (other.pressed(), *i) < rank)
                .fold(Duration::ZERO, |cost, (_, (other, _))| {
                    cost.saturating_add(other.switch_in.value()).saturating_add(other.step.value())
                });
            left.saturating_sub(ahead)
        })
        .min()
}

/// A batch for the running mind and the ready mind in `slot` with the other decoding ready minds, the most pressed
/// first, as many as the streams beside her hold; `None` when she or the running mind does not decode, or the Core
/// binds one stream. A batch is one decode step: a mind still prefilling is never in one.
fn batch_with<K>(situation: &Situation<K>, slot: usize) -> Option<Batch> {
    let decoding = |mind: &Mind<K>| matches!(mind.phase, Phase::Decode);
    let width = (situation.batch_width as usize).saturating_sub(1);
    let ready = situation.ready.as_slice();
    let running = situation.running.as_ref()?;
    if width == 0 || !decoding(running) || !ready.get(slot).is_some_and(decoding) {
        return None;
    }
    Some(Batch::With(slot))
}

/// The least a step of hers is worth taking: a decode step, or a prefill chunk long enough that its
/// tokens take at least as long as its fixed part (twice that part), so the envelope serves the queue
/// before her room shrinks to chunks that pay a full step for a token. Before her fixed part is measured, her step.
fn worthwhile_step<K>(mind: &Mind<K>) -> Duration {
    match mind.overhead.measured() {
        Some(fixed) => fixed * 2,
        None => mind.step.value(),
    }
}

/// Where the background turn served next stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Head {
    Running,
    Ready(Slot),
}

/// Keep a paid visit together. Finish a leading read within one batch. Otherwise the longest wait wins,
/// with admission order breaking ties. This also preserves position on a refused step.
/// A waiting decoder already riding another stream needs no separate lead.
pub fn background_head<K>(situation: &Situation<K>) -> Option<(Head, &Mind<K>)> {
    let round = situation.ready.len() as u64 + 1; // usize to u64: lossless on every target we build
    let needs_the_lead = |mind: &Mind<K>| {
        mind.deadline.is_none()
            && match (mind.phase, mind.unserved) {
                (Phase::Prefill { .. }, _) | (Phase::Decode, Measured::Unmeasured) => true,
                (Phase::Decode, Measured::Value(frames)) => frames > round,
            }
    };
    // A recent step on her own lead says nothing about whether she can ride another stream.
    // Keep charging her visit until its credit runs out. Only a waiting decoder may be riding.
    if let Some(mind) = situation.running.as_ref().filter(|mind| mind.deadline.is_none()) {
        return Some((Head::Running, mind));
    }
    let mut waiting = situation.ready.iter().enumerate().filter(|(_, mind)| needs_the_lead(mind));
    let first = waiting.next()?;
    let picked = match first.1.phase {
        Phase::Prefill { remaining, .. } if remaining <= u64::from(situation.batch_tokens) => first,
        _ => {
            waiting.fold(first, |oldest, next| if next.1.waited > oldest.1.waited { next } else { oldest })
        }
    };
    Some((Head::Ready(picked.0), picked.1))
}

/// The least Core time a background step is worth taking for: what it costs whatever it moves (her step's fixed part
/// and both switches, hers in and the running mind's back), and the rows that length of visit is worth ([`visit`]: long
/// enough that starting pays, short enough that the `acts` it holds up barely feel it).
pub(super) fn background_price<K>(situation: &Situation<K>, acts: NonZeroU32, head: Head, mind: &Mind<K>) -> Duration {
    let switches = match (head, &situation.running) {
        (Head::Ready(_), Some(running)) => mind.switch_in.value() + running.switch_in.value(),
        (Head::Ready(_), None) => mind.switch_in.value(),
        (Head::Running, _) => Duration::ZERO,
    };
    let starting = mind.overhead.value() + switches;
    // Before her fixed part is measured, two rows: one alone reads as the price of a row, so a class paying a row at a
    // time would never learn that most of its step is fixed (simulated 2026-12-25: 5,000 rows in 423 s, one a step).
    let least = match mind.overhead.measured() {
        Some(_) => Duration::ZERO,
        None => mind.step.value() * 2,
    };
    starting + visit(acts, starting, Urgency::act_bound()).max(least)
}

/// The share of her remaining phase a decision finished: `moved` of the `left` tokens she had when
/// it was made (at most all of it; a remainder predicted short is finished, not exceeded).
pub fn served(moved: u64, left: Known<u64>) -> Measured<f64> {
    match left.measured() {
        Some(left) if left > 0 => Measured::Value(moved.min(left) as f64 / left as f64),
        Some(_) | None => Measured::Unmeasured,
    }
}

/// One step per bounded stream, including the cost of getting back to it.
#[derive(Clone, Copy)]
struct Round {
    plain: Duration,
    cost: Duration,
    bound: Duration,
    count: u32,
}

// Fair shares consider every queued decoder. Only the selected background
// head leads before the bounded peers need their next turn.
struct Rounds {
    bounded: Round,
    returning: Round,
    all: Round,
}

impl Round {
    fn measure<K>(s: &Situation<K>, competing: Option<&Mind<K>>) -> Rounds {
        let empty = Self { plain: Duration::ZERO, cost: Duration::ZERO, bound: Duration::MAX, count: 0 };
        let sample = competing.is_some() && s.batch_width == 1;
        let mut round = empty;
        let mut bounded = empty;
        // Every decoder on a single sequence must eventually bind. Counting
        // only the next background head makes the floor oscillate as cheap
        // and expensive heads alternate. A batch can carry its peers.
        for mind in s.running.iter().chain(&s.ready) {
            if mind.deadline.is_some() {
                round = round.with(mind);
                bounded = bounded.with(mind);
            } else if sample && mind.phase == Phase::Decode {
                round = round.with(mind);
            }
        }
        if !sample {
            if let Some(head) = competing { round = round.with(head); }
            round.plain = Duration::ZERO;
        }
        let returning = match competing {
            Some(head) if sample => bounded.with(head),
            _ => round,
        };
        Rounds { bounded, returning, all: round }
    }

    fn with<K>(self, m: &Mind<K>) -> Self {
        Self {
            plain: if m.phase == Phase::Decode { self.plain.saturating_add(m.step.value()) } else { self.plain },
            cost: self.cost.saturating_add(m.switch_in.value()).saturating_add(m.step.value()),
            bound: m.deadline.map_or(self.bound, |limit| self.bound.min(limit)),
            count: self.count.saturating_add(1),
        }
    }

    // A switch followed immediately by another switch never gives the sampler
    // a plain decode step. Repay only the fraction of the bind whose sampling
    // time no longer fits. At full overload this reaches the old bind limit.
    fn bind_floor(self, bind: Duration) -> Duration {
        if self.plain.is_zero() || self.cost >= self.bound { return bind; }
        let need = self.plain.saturating_sub(self.bound - self.cost);
        bind.mul_f64(need.as_secs_f64() / self.plain.as_secs_f64())
    }

    fn fits(self) -> bool {
        self.cost <= self.bound
    }

    fn fits_with_samples(self) -> bool {
        self.plain <= self.bound.saturating_sub(self.cost) && self.fits()
    }
}

// Before paying for a serial background restore, can refreshing a peer
// first buy a visit as long as the copy? Reserve both promised steps
// for every returning decoder. A prefill has a different chunk price.
fn repayable<K>(s: &Situation<K>, slot: Slot, returning: Round, minimum: Duration) -> bool {
    let head = &s.ready[slot];
    let Some(bind) = head.switch_in.measured() else { return false };
    if s.batch_width != 1 || head.switch_unpriced || bind <= minimum
        || returning.cost.saturating_add(returning.plain).saturating_add(bind - minimum) > returning.bound
        || s.running.iter().chain(&s.ready).any(|m| m.deadline.is_some() && m.phase != Phase::Decode)
    {
        return false;
    }
    // Debt accrues at one share. After the price of entry plus a
    // circuit, stop deferring for efficiency even if arrivals keep
    // spoiling that window. The compulsory return check still applies.
    let Some(peers) = NonZeroU32::new(returning.count.saturating_sub(1)) else { return false };
    let price = background_price(s, peers, Head::Ready(slot), head);
    price.checked_mul(returning.count)
        .and_then(|debt| debt.checked_add(returning.bound))
        .is_some_and(|limit| head.waited < limit)
}

/// On a single sequence, spend useful decode time up to the cost of the
/// bind. A new urgent arrival can interrupt. An urgent stream already
/// waiting when we started is included in the round like every other peer.
fn earning_bind<K>(s: &Situation<K>, round: Round, crowded: bool) -> bool {
    let Some(running) = s.running.as_ref() else { return false };
    let (Some(held), Some(bind)) = (running.on_core.measured(), running.switch_in.measured()) else { return false };
    if s.batch_width > 1 || running.phase != Phase::Decode || running.deadline.is_none()
        || held >= bind || running.switch_unpriced || s.ready.is_empty()
    {
        return false;
    }
    let urgent = |m: &Mind<K>| m.urgency > running.urgency;
    // Equal-class voluntary switches already pay chosen_tenure. Only
    // enforce a floor where the queue can bypass that policy decision.
    if !crowded && !s.background_owed {
        // An urgent peer already waiting through the bind is in the round.
        // While its measured return fits, unrelated background copy prices
        // must not cut service at the sampling boundary. A fresh call can interrupt.
        return s.ready.iter().any(urgent) && !s.ready.iter().any(|m| urgent(m) && m.waited <= held);
    }
    if round.fits_with_samples() {
        // An earned background visit has no deadline. Reserve its share of
        // the round. For bounded peers, actual queue slack prices the next step.
        let step = running.step.value();
        let spare = round.bound.saturating_sub(round.cost) / round.count;
        if (s.background_owed && held >= step.saturating_add(spare)) || s.ready.iter().any(|m| urgent(m) && m.waited <= held) {
            return false;
        }
        return !crowded;
    }
    // The bounded running stream above contributes at least one visit.
    // Never renew this protection past a peer's deadline plus a full
    // circuit. A single cold restore can otherwise keep resetting it.
    held < round.bind_floor(bind).min(round.bound / round.count) && !s.ready.iter().any(|m| {
        // A projected overload is not an arrival. Preserve the same
        // interrupt semantics on either side of the round boundary,
        // but never delay an urgent peer when its return is at risk.
        (urgent(m) && (crowded || m.waited <= held))
            || m.deadline.is_some_and(|limit| m.waited >= limit.saturating_add(round.cost))
    })
}

/// The lane as a use case, over any `Copy` mind key.
#[derive(Debug, Clone, Copy)]
pub struct Lane<K>(PhantomData<K>);

impl<K: Copy + Debug + PartialEq + Send + 'static> UseCase for Lane<K> {
    type Situation = Situation<K>;
    type Action = Action;
    type Outcome = Outcome<K>;
    const NAME: &'static str = "lane";

    fn envelope(situation: &Situation<K>, admissible: &mut Vec<Action>) -> Gate<Action> {
        // A single-stream restore can stop after one row at a checkpoint or label boundary.
        // Elapsed time alone can spend the entire visit on its first slow step. Beyond
        // this minimum the measured bind, debt and deadlines decide how long to stay.
        if situation.batch_width == 1 && situation.running.as_ref().is_some_and(|m| m.visit == DecodeVisit::SecondDue) {
            return Gate::Forced(Action::Continue);
        }
        let ready = situation.ready.as_slice();
        // A mind the next step would carry past her deadline goes next (the most pressed), whatever
        // any policy prefers: a step cannot be preempted, so forcing her only once she is past it
        // misses the bound by a step every time (the M5, 2026-11-25 19:56 to 20:06Z: 1,037 violations,
        // p50 1.014 of the bound). The next step is the running mind's measured one; a step not yet
        // measured is a cost not yet seen.
        //
        // Waiters are served one a step, so a waiter with `k` more pressed ahead of her is reached only
        // after `k + 1` steps: the most pressed goes next as soon as any waiter's slack is within her
        // rank's steps (earliest deadline first, counting the queue). Checked one at a time, a crowd
        // nearing the bound together each looked safe and overran by a step apiece (the M5, 2026-11-25
        // 20:54 to 21:04Z: 929 violations, p50 1.02 of the bound, twelve resident turns at once).
        // Background work's guarantee, before any bound: the head of its queue leads the step her class has paid for by
        // waiting. Ranked under the bounds it was no guarantee, since a crowd is always at its bound: the M5 on
        // b25fb1774d, 2026-12-25 08:12-12:29Z, a dream review waited 15,423 s while 573 turns finished. What it takes
        // from the acts is its equal share and no more (`lane_core::Debt`), in chunks cut to what is owed.
        // Room includes measured binds. Budget a completed step too, using the current bind
        // as an estimate only when a waiting peer has yet to pay its own.
        let resume = || {
            let active = situation.running.as_ref().and_then(|running| running.switch_in.measured());
            ready.iter().filter(|peer| peer.deadline.is_some()).map(|peer| {
                match (peer.switch_in.measured(), active) {
                    (None, Some(cost)) => peer.step.value() + cost,
                    _ => peer.step.value(),
                }
            }).max()
        };
        let pressed = || ready.iter().enumerate().filter(|(_, mind)| mind.deadline.is_some()).min_by_key(|(_, mind)| mind.pressed());
        let background = background_head(situation);
        let competing = background.filter(|(_, mind)| mind.phase == Phase::Decode);
        let Rounds { bounded, returning, all: round } = Round::measure(situation, competing.map(|(_, mind)| mind));
        let next = situation.running.as_ref().map_or(Duration::ZERO, worthwhile_step); // map_or: no one running takes no step
        let remaining = room(situation, situation.running.as_ref().map(|running| &running.mind)).zip(resume());
        let crowded = remaining.is_some_and(|(left, step)| left <= next + step);
        if earning_bind(situation, round, crowded) {
            return Gate::Forced(Action::Continue);
        }
        if situation.background_owed {
            match background {
                Some((Head::Running, mind)) if mind.phase == Phase::Decode => {
                    // The first step guarantees progress. Further tokens spend credit only while the
                    // waiting turns still have room for the return switch and their own step.
                    // When the binds alone exhaust a round, buying another bind for every
                    // token makes the overload worse. Spend at most one bind of earned time.
                    // A second queued background decoder cannot spend the same credit.
                    // Counting its bind here allowed a paid visit to run past zero room.
                    let amortize = !returning.fits_with_samples()
                        && mind.on_core.value() < returning.bind_floor(mind.switch_in.value());
                    if amortize || remaining.is_none_or(|(left, step)| left >= mind.step.value() + step) {
                        return Gate::Forced(Action::Continue);
                    }
                }
                Some((Head::Running, mind)) => {
                    // A paid prefill already advanced on entry. Spend further credit only if
                    // another whole batch leaves the bounded peers room to resume. Yielding
                    // leaves the unpaid balance in Debt, and never shrinks the GPU batch.
                    if remaining.is_none_or(|(left, resume)| {
                        mind.next_step(situation.batch_tokens).is_some_and(|chunk| chunk + resume <= left)
                    }) {
                        return Gate::Forced(Action::Continue);
                    }
                }
                Some((Head::Ready(slot), mind)) => {
                    // Renew the earliest deadline before paying for a decode that would miss it.
                    // The credit stays owed. An infeasible round must still make progress.
                    if let (Phase::Decode, Some((peer, waiter))) = (mind.phase, pressed()) {
                        // A single stream commits to the next decode as well (SecondDue).
                        let step = mind.step.value();
                        let minimum = if situation.batch_width == 1 { step.saturating_mul(2) } else { step };
                        let bind = mind.switch_in.value();
                        let visit = bind.saturating_add(minimum);
                        let too_short = remaining.is_some_and(|(left, resume)| left < bind.saturating_mul(2).saturating_add(resume))
                            && repayable(situation, slot, returning, minimum);
                        if situation.running.as_ref().is_some_and(|active| active.on_core.measured().is_some())
                            && (too_short || waiter.slack().bounded().is_some_and(|left| left < visit + waiter.step.value()))
                            && returning.fits_with_samples()
                            // Allow one bound and one circuit to price an unknown switch.
                            // A priced visit can renew the nearest peer before spending its credit.
                            && (!mind.switch_unpriced || mind.waited < returning.bound.saturating_add(returning.cost))
                        {
                            return Gate::Forced(batch_with(situation, peer).map_or(Action::Switch(peer), Action::Batch));
                        }
                    }
                    return Gate::Forced(Action::Switch(slot));
                }
                None => {} // nobody of the class needs the lead: the acts decide
            }
        }
        if let Some((slot, waiter)) = crowded.then(pressed).flatten() {
            // a waiter at her bound who decodes is served by a batch with the running mind: one step, both advance
            if let Some(batch) = batch_with(situation, slot) {
                return Gate::Forced(Action::Batch(batch));
            }
            // A two-party tenure cannot spend the time needed to bring back another
            // class. Keep the measurement step and amortize when the round cannot fit.
            if situation.running.as_ref().is_some_and(|running| {
                (running.switch_unpriced || competing.is_none() || !bounded.fits())
                    && tenure(situation, running, waiter).is_some()
            }) {
                return Gate::Forced(Action::Continue);
            }
            return Gate::Forced(Action::Switch(slot));
        }
        let bounded = |mind: &Mind<K>| mind.deadline.is_some();
        // A dream holds the Core from an act only while her class is owed (above): past that, running, it yields at once
        // to a mind with a bound, riding her step as a batch when both decode. Left to the policy until her bound, a
        // dream's prefill was cut to the chunk her slack left (replay of session 8b3a9b3c, need-first: 83
        // tokens a step against 307, residents' p50 38 s against 23).
        if situation.running.as_ref().is_some_and(|running| !bounded(running)) {
            if let Some((slot, _)) = ready.iter().enumerate().filter(|(_, mind)| bounded(mind)).min_by_key(|(_, mind)| mind.pressed()) {
                return Gate::Forced(batch_with(situation, slot).map_or(Action::Switch(slot), Action::Batch));
            }
        }
        // Priority classes, the bound as aging (CLAUDE.md goal 9): a policy chooses only among the most
        // urgent minds present; a less urgent one steps when none is ready, or when her bound forces
        // her above. A policy's objective (finish the least work left first) would otherwise serve
        // short background work ahead of a mind's act (the M5, 2026-11-25 21:09 to 21:19Z: dream
        // consolidation at Content took 62% of the Core from residents at Want).
        let top = ready.iter().map(|mind| mind.urgency).chain(situation.running.iter().map(|running| running.urgency)).max();
        let in_class = |mind: &Mind<K>| Some(mind.urgency) == top;
        let switches = ready.iter().enumerate().filter(|(_, mind)| in_class(mind)).map(|(slot, _)| Action::Switch(slot));
        let Some(running) = &situation.running else {
            if ready.is_empty() {
                return Gate::Forced(Action::Idle);
            }
            admissible.extend(switches);
            return Gate::Choose;
        };
        // Finish first: her measured remainder costs less than bringing anyone in.
        let cheapest_switch = ready.iter().filter_map(|mind| mind.switch_in.measured()).min();
        let finishing = matches!((running.remaining.measured(), running.step.measured(), cheapest_switch), (Some(left), Some(step), Some(switch)) if step.mul_f64(left as f64) < switch);
        let outranked = !in_class(running);
        if (finishing && !outranked) || ready.is_empty() || !ready.iter().any(in_class) {
            return Gate::Forced(Action::Continue);
        }
        if !outranked {
            admissible.push(Action::Continue);
        }
        // A policy's switch away from her is paid for by her service alone: left to choose, the
        // 5090's linear-UCB switched away 2,032 times in 1,011 s, 2,006 of them after one token, 459 of 528 engine
        // seconds moving KV (Codex, 2026-12-08 02:45Z, trace 13b11d05fe28403b). Outranked, the class decides.
        admissible.extend(switches.filter(|action| outranked || !matches!(action, Action::Switch(slot) if chosen_tenure(situation, running, &ready[*slot]).is_some())));
        // the running mind and the ready minds of the top class that decode, as many as the streams beside her hold:
        // a batch is one decode step, so a mind still prefilling is never in one
        let decoding = |mind: &Mind<K>| matches!(mind.phase, Phase::Decode);
        let width = (situation.batch_width as usize).saturating_sub(1);
        if width > 0 && !outranked && decoding(running) {
            let last = ready.iter().enumerate().filter(|(_, mind)| in_class(mind) && decoding(mind)).take(width).last();
            if let Some((through, _)) = last {
                // One batch step serves the running mind and every member at about one step's cost (the M5, 2026-11-28:
                // four minds 67.1 -> 141.6 tok/s aggregate; the 5090: 160.0 -> 435.8), so continuing her alone, or
                // switching to a member and leaving her waiting, is dominated by it and not offered. A switch to a
                // mind outside the batch (one still prefilling) stays the policy's to weigh against it.
                admissible.retain(|action| match action {
                    Action::Continue => false,
                    Action::Switch(slot) => *slot > through || !decoding(&ready[*slot]),
                    Action::Batch(_) | Action::Idle => true,
                });
                admissible.push(Action::Batch(Batch::Peers));
            }
        }
        Gate::Choose
    }

    fn constraint(outcome: &Outcome<K>) -> Option<Violation> {
        outcome.waited.overrun().map(|(wait, bound)| Violation { constraint: "a ready mind's wait bound (s)", measured: wait.as_secs_f64(), limit: bound.as_secs_f64() })
    }
}

/// Need first: the most urgent ready mind is switched in when she needs the Core more than the running
/// one (an addressed mind takes the next step); otherwise the running one continues; with nobody
/// running, the most urgent, longest-waiting mind starts. The envelope keeps every wait inside its
/// bound whatever this prefers. The baseline the cost model is measured against.
#[derive(Debug, Clone, Copy, Default)]
pub struct NeedFirst;

impl<K: Copy + Debug + PartialEq + Send + 'static> Policy<Lane<K>> for NeedFirst {
    fn id(&self) -> PolicyId {
        PolicyId { name: "need-first", parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation<K>, admissible: &[Action]) -> Choice {
        let best = situation.ready.iter().enumerate().max_by(|(_, a), (_, b)| a.urgency.cmp(&b.urgency).then(a.waited.cmp(&b.waited)));
        let wanted = match (&situation.running, best) {
            (Some(running), Some((slot, mind))) if mind.urgency > running.urgency => Action::Switch(slot),
            (Some(_), _) => Action::Continue,
            (None, Some((slot, _))) => Action::Switch(slot),
            (None, None) => Action::Idle,
        };
        Choice::wanted_or_envelopes_first(admissible, &wanted)
    }
}

/// The algorithm serving runs unless its configuration names another: the stock linear UCB over the
/// lane's features. Least left first (`lane_least_left`) is registered for replay; on the M5 (bf202b5507,
/// 2026-12-14 09:52-10:07Z) 4,511 of 5,259 decisions were forced by the bound, so no policy decided the window.
pub const SERVING: &str = super::super::linear_ucb::NAME;

/// How many decisions the lane keeps for replay, and how many a learner remembers: one per step, so
/// at 26 ms a step about three and a half minutes, what replay can check a learner against.
pub const DECISIONS: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(8_192) {
    Some(decisions) => decisions,
    None => std::num::NonZeroUsize::MIN,
};

/// The lane's algorithms by name: the baseline, need-first, the cost model over the lane's history,
/// and the stock linear UCB over the lane's features. A caller (the Core's driver) creates the one
/// its configuration names.
pub fn algorithms<K: Copy + Debug + PartialEq + Send + 'static>() -> Result<super::super::Algorithms<Lane<K>>, super::super::Unknown> {
    use super::lane_features::{FEATURES, TARGETS};
    super::super::Algorithms::default()
        .register("baseline", || Box::new(super::super::Baseline))? // cold: the registry is built once, when the lane is
        .register("need-first", || Box::new(NeedFirst))? // cold: the registry is built once, when the lane is
        .register("cost-model", || Box::new(super::lane_cost::CostModel::unseeded()))? // cold: the registry is built once, when the lane is
        .register(super::lane_least_left::NAME, || Box::new(super::lane_least_left::LeastLeft))? // cold: the registry is built once, when the lane is
        .register(super::super::linear_ucb::NAME, || Box::new(super::super::LinearUcb::<Lane<K>, FEATURES, TARGETS>::new(DECISIONS))) // cold: the registry is built once, when the lane is
}
