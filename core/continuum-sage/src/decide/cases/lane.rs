//! The lane: who takes the Core's next step (THE-LANE-ON-SAGE.md, "When to switch"). How long a mind
//! keeps the Core is an outcome of these choices, never a parameter: a deep mind whose pages went cold
//! costs more to bring in, and a policy that sees her features finds that out.
//! hot-path: the lane decides at every Core step (THE-LANE-ON-SAGE.md, "The types").
//!
//! It decides at every step, so it allocates nothing past its buffers' high-water mark: actions name ready minds by
//! slot (their index in `ready`) and a batch by its membership rule; a mind's key is `Copy`.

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
    pub mind: K,
    pub urgency: Urgency,
    /// Ready and waiting for the Core this long.
    pub waited: Duration,
    /// Her wait bound at this urgency (`Urgency::wait_bound`): before the next step would carry her past
    /// it, the envelope steps her. `None` for background work, whose guarantee is its class's queue
    /// staying in check (`Situation::background_owed`).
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

    /// The time her features are measured against: her bound, or for background work the bound acts
    /// are held to, so every mind's times are on one scale.
    pub fn scale(&self) -> Duration {
        self.deadline.unwrap_or_else(Urgency::act_bound) // unwrap_or_else: background work has no bound of its own, so it is measured on the act bound's scale by design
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
    /// The background class (minds with no per-item bound) is owed a step: its served rate has fallen
    /// behind its arrival rate, so its queue would grow (`lane_history::LaneHistory::background`).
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

/// What a decision window measured.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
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
/// or as little and earlier) is reached after `k` turns, each as long as the longest waiter's measured
/// step and switch. Her room is her slack less those turns; the queue's room is the least of them.
/// `None` when no bounded mind waits. Counting only one step ahead, or the running mind's time a token
/// for a step, let a crowd overrun by a step apiece (the M5, 2026-11-25 21:45 to 21:55Z: 1,005 act
/// violations at p50 1.02 of the bound).
pub fn room<K: PartialEq>(situation: &Situation<K>, stepping: Option<&K>) -> Option<Duration> {
    let waiting = || situation.running.iter().chain(situation.ready.iter()).filter(move |mind| stepping != Some(&mind.mind)).filter_map(|mind| mind.slack().bounded().map(|left| (mind, left)));
    let turn = waiting().map(|(mind, _)| mind.step.value() + mind.switch_in.value()).max()?;
    waiting()
        .enumerate()
        .map(|(at, (_, left))| {
            let ahead = waiting().enumerate().filter(|&(other_at, (_, other))| (other, other_at) < (left, at)).count() as u32;
            left.saturating_sub(turn * ahead)
        })
        .min()
}

/// A background step that can share a live decoder's time. A prefill carries
/// its row limit through to the driver. A parked decode needs a priced switch.
enum BackgroundStep {
    Prefill { slot: usize, rows: u32 },
    Decode(Action),
}

fn background_step<K: PartialEq>(situation: &Situation<K>) -> Option<BackgroundStep> {
    let live = situation.running.as_ref()?;
    if live.deadline.is_none() || live.switch_unpriced || !matches!(live.phase, Phase::Decode) {
        return None;
    }
    let room = room(situation, None)?;
    let held = live.on_core.measured()?;
    situation.ready.iter().enumerate().filter(|(_, m)| m.deadline.is_none()).filter_map(|(slot, dream)| {
        let bind = dream.switch_in.measured()?;
        let whole = dream.next_step(situation.batch_tokens)?;
        // A falling arrival rate cannot erase an outstanding request.
        if !situation.background_owed && dream.waited < bind.checked_add(whole)? {
            return None;
        }
        let step = match dream.phase {
            Phase::Decode => {
                let action = match batch_with(situation, slot) {
                    Some(batch) => Action::Batch(batch),
                    None if !whole.is_zero() && held >= whole && bind.checked_add(whole)? < room => Action::Switch(slot),
                    None => return None,
                };
                BackgroundStep::Decode(action)
            }
            Phase::Prefill { remaining, .. } => {
                // Eligibility still costs the bind and one row of live service. Once earned,
                // let the rows repay the fixed cost of this visit, within every live bound.
                if bind.checked_add(dream.next_step(1)?)? >= held { return None; }
                let visit = bind.saturating_add(dream.overhead.value()).saturating_mul(2);
                let budget = room.min(held.max(visit)).checked_sub(bind)?;
                let mut high = remaining.min(u64::from(situation.batch_tokens)) as u32;
                let mut low = 0;
                while low < high {
                    let mid = low + (high - low).div_ceil(2);
                    if dream.next_step(mid)? < budget { low = mid } else { high = mid - 1 }
                }
                if low == 0 || bind.checked_add(dream.next_step(low)?)?.is_zero() { return None }
                BackgroundStep::Prefill { slot, rows: low }
            }
        };
        Some((dream.waited, step))
    }).max_by_key(|(waited, _)| *waited).map(|(_, step)| step)
}

/// Use the same offer snapshot for the selected stream's physical step.
pub fn prefill_limit<K: PartialEq>(situation: &Situation<K>, mind: &K) -> Option<u32> {
    let BackgroundStep::Prefill { slot, rows } = background_step(situation)? else { return None };
    (&situation.ready[slot].mind == mind).then_some(rows)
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

/// The share of her remaining phase a decision finished: `moved` of the `left` tokens she had when
/// it was made (at most all of it; a remainder predicted short is finished, not exceeded).
pub fn served(moved: u64, left: Known<u64>) -> Measured<f64> {
    match left.measured() {
        Some(left) if left > 0 => Measured::Value(moved.min(left) as f64 / left as f64),
        Some(_) | None => Measured::Unmeasured,
    }
}

/// The lane as a use case, over any `Copy` mind key.
#[derive(Debug, Clone, Copy)]
pub struct Lane<K>(PhantomData<K>);

impl<K: Copy + Debug + PartialEq + Send + 'static> UseCase for Lane<K> {
    type Situation = Situation<K>;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "lane";

    fn envelope(situation: &Situation<K>, admissible: &mut Vec<Action>) -> Gate<Action> {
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
        let next = situation.running.as_ref().map_or(Duration::ZERO, worthwhile_step); // map_or: no one running takes no step
        // Only minds with a per-item bound crowd it (`room`); background work has none.
        let crowded = room(situation, situation.running.as_ref().map(|running| &running.mind)).is_some_and(|room| room <= next);
        let overdue = ready.iter().enumerate().filter(|(_, mind)| crowded && mind.deadline.is_some()).min_by_key(|(_, mind)| mind.pressed());
        if let Some((slot, _)) = overdue {
            // a waiter at her bound who decodes is served by a batch with the running mind: one step, both advance
            if let Some(batch) = batch_with(situation, slot) {
                return Gate::Forced(Action::Batch(batch));
            }
            // her switch is paid for only once the running mind has been served as long: until then it buys transitions
            if situation.running.as_ref().is_some_and(|running| tenure(situation, running, &ready[slot]).is_some()) {
                return Gate::Forced(Action::Continue);
            }
            return Gate::Forced(Action::Switch(slot));
        }
        // Background work's guarantee: when its class is owed (served behind arrival, its queue would
        // grow), it gets steps, but never in a mind's way (Joel, 2026-12-03: "Dreams aren't supposed to
        // get in the way and she should still [get] inference time"). Taking every step while owed, a
        // boot's burst of dreams held the Core for minutes: the M5 on 5ebf95e665, 08:08-08:14Z, 13 dream
        // turns took 160 s of 201 s decoding and the residents' first turns took 292 s and 393 s (25 s
        // on a free Core); in the first 15 min of every recorded boot the class was owed on about half
        // the decisions. With a bounded mind running or ready, a decoding dream rides her step as a batch
        // (one step, both advance); with none, the dream takes the Core.
        let bounded = |mind: &Mind<K>| mind.deadline.is_some();
        // A dream never holds the Core from an act (idle priority): running, it yields at once to a mind
        // with a bound, riding her step as a batch when both decode. Left to the policy until her bound, a
        // dream's prefill was cut to the chunk her slack left (replay of session 8b3a9b3c, need-first: 83
        // tokens a step against 307, residents' p50 38 s against 23).
        if situation.running.as_ref().is_some_and(|running| !bounded(running)) {
            if let Some((slot, _)) = ready.iter().enumerate().filter(|(_, mind)| bounded(mind)).min_by_key(|(_, mind)| mind.pressed()) {
                return Gate::Forced(batch_with(situation, slot).map_or(Action::Switch(slot), Action::Batch));
            }
            // With only background peers, even a cheap continuous reply must
            // yield once a visit has paid for the next peer's switch.
            if let Some(live) = &situation.running {
                let oldest = ready.iter().enumerate().filter(|(_, m)| m.urgency == live.urgency).max_by_key(|(_, m)| m.waited);
                if let Some((slot, peer)) = oldest {
                    if peer.waited >= live.on_core.value() && chosen_tenure(situation, live, peer).is_none() && batch_with(situation, slot).is_none() {
                        admissible.push(Action::Switch(slot));
                        return Gate::Choose;
                    }
                }
            }
        }
        if situation.background_owed {
            let dreams = || ready.iter().enumerate().filter(|(_, mind)| !bounded(mind));
            if situation.running.as_ref().is_some_and(bounded) {
                if let Some(batch) = dreams().filter(|(_, mind)| matches!(mind.phase, Phase::Decode)).max_by_key(|(_, mind)| mind.waited).and_then(|(slot, _)| batch_with(situation, slot)) {
                    return Gate::Forced(Action::Batch(batch));
                }
            } else if situation.running.is_none() && !ready.iter().any(bounded) {
                if let Some((slot, _)) = dreams().max_by_key(|(_, mind)| mind.waited) {
                    return Gate::Forced(Action::Switch(slot));
                }
            }
        }
        if let Some(step) = background_step(situation) {
            return Gate::Forced(match step {
                BackgroundStep::Prefill { slot, .. } => Action::Switch(slot),
                BackgroundStep::Decode(action) => action,
            });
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

    fn constraint(outcome: &Outcome) -> Option<Violation> {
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
