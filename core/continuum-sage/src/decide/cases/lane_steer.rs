//! The lane's decision as one object every driver of the Core uses (ONE-FRAME-ONE-MEMORY.md, "Centralized and
//! distributed"): the live persona scheduler and the simulator each fill its situation from what they own (the
//! provider), ask it who steps, and tell it what the step moved; it closes each decision with its outcome. So the
//! simulator runs the decision code serving runs, and any algorithm registered for the lane plugs in by name.
//! hot-path: the lane decides at every Core step; nothing here allocates past its buffers' high-water mark.

use std::fmt::Debug;
use std::time::Duration;

use super::super::algorithms::Unknown;
use super::super::measured::Measured;
use super::super::record::{DecisionId, Decided, Decider};
use super::lane::{self, Action, Lane, Mind, Situation, SLOTS};

/// A decision taken and not yet closed: when, and how much of the stepped mind's phase was left.
#[derive(Debug, Clone, Copy)]
struct Open {
    id: DecisionId,
    at: Duration,
    left: Measured<u64>,
}

/// The lane's one decider and the situation its provider fills.
pub struct Steer<K: Copy + Debug + PartialEq + Send + 'static> {
    decider: Decider<Lane<K>>,
    situation: Situation<K>,
    open: Option<Open>,
    moved: u64,
    switching: Duration,
    algorithm: &'static str,
}

impl<K: Copy + Debug + PartialEq + Send + 'static> Steer<K> {
    /// The lane deciding with the algorithm registered as `algorithm`; refused when none is.
    pub fn new(algorithm: &'static str) -> Result<Self, Unknown> {
        let policy = lane::algorithms::<K>()?.create(algorithm)?;
        Ok(Self {
            decider: Decider::new(policy, lane::DECISIONS), // cold: built once, with its driver
            situation: Situation { running: None, ready: Vec::with_capacity(SLOTS), batch_width: 1, background_owed: false }, // cold: refilled in place
            open: None,
            moved: 0,
            switching: Duration::ZERO,
            algorithm,
        })
    }

    pub fn algorithm(&self) -> &'static str {
        self.algorithm
    }

    pub fn decider(&mut self) -> &mut Decider<Lane<K>> {
        &mut self.decider
    }

    /// The situation the provider refills before each decision: who runs, who is ready (the first [`SLOTS`]
    /// offered, in the order the provider ranks them), the streams the engine binds, the background account.
    pub fn situation(&mut self) -> &mut Situation<K> {
        &mut self.situation
    }

    /// The step's tokens, as the driver moves them.
    pub fn moved(&mut self, tokens: u64) {
        self.moved += tokens;
    }

    /// Time the Core spent bringing a mind in under the open decision.
    pub fn switched(&mut self, took: Duration) {
        self.switching += took;
    }

    /// Close the open decision on the situation as it stands at `now` (its engine time, the longest wait of any
    /// bounded mind against her bound, what it switched and served), then decide on it. `None`: the decider
    /// answered no action (the lane never defers, and every decision is closed at the next, so it is counted).
    pub fn decide(&mut self, now: Duration) -> Option<Action> {
        if let Some(Open { id, at, left }) = self.open.take() {
            let worst = self.situation.ready.iter().filter_map(|mind| mind.deadline.map(|bound| (mind.waited, bound))).max_by_key(|&(waited, _)| waited);
            let (worst_wait, worst_deadline) = worst.unwrap_or((Duration::ZERO, Duration::MAX)); // unwrap_or: no bounded mind waiting is no wait against any bound
            let moved = std::mem::take(&mut self.moved);
            let outcome = lane::Outcome { tokens: Measured::Value(moved), engine: now.saturating_sub(at), worst_wait, worst_deadline, switching: std::mem::take(&mut self.switching), served: lane::served(moved, left) };
            let _ = self.decider.outcome(id, outcome);
        }
        let (id, action) = match self.decider.decide(&self.situation, &[]) {
            Decided::Act(id, action) => (id, action),
            Decided::Defer(..) | Decided::Full { .. } => {
                continuum_base::probe!(class = "lane.undecided", "the lane answered no action");
                return None;
            }
        };
        let left = self.lead(action).map_or(Measured::Unmeasured, |mind| mind.remaining); // map_or: idle steps no one
        self.open = Some(Open { id, at: now, left });
        Some(action)
    }

    /// The mind an action leads with: the running mind, the ready mind switched to, or a batch's running mind.
    pub fn lead(&self, action: Action) -> Option<&Mind<K>> {
        match action {
            Action::Continue | Action::Batch(_) => self.situation.running.as_ref(),
            Action::Switch(slot) => self.situation.ready.get(usize::from(slot)),
            Action::Idle => None,
        }
    }

    /// Every mind an action steps, the lead first: a batch's running mind, then its ready minds by slot.
    pub fn members(&self, action: Action) -> impl Iterator<Item = &Mind<K>> + '_ {
        let beside = match action {
            Action::Batch(mask) => mask,
            Action::Continue | Action::Switch(_) | Action::Idle => 0,
        };
        let ready = self.situation.ready.iter().take(SLOTS).enumerate().filter(move |&(slot, _)| beside >> slot & 1 == 1).map(|(_, mind)| mind);
        self.lead(action).into_iter().chain(ready)
    }
}

/// When the lane expects to step one ready mind, from its decision's situation: what it publishes for the minds'
/// pages to be moved against (ONE-FRAME-ONE-MEMORY.md, step 3's decision: one forecast, published).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Expected<K> {
    pub mind: K,
    /// From the decision, how long until the lane steps her.
    pub within: Duration,
    /// How wrong that may be: one waiter's turn (her step and switch), the grain the lane serves at.
    pub spread: Duration,
}

impl<K: Copy + Debug + PartialEq + Send + 'static> Steer<K> {
    /// The lane's forecast of its ready minds at the decision just taken, without asking the chooser again: waiters
    /// are reached one a turn, the most pressed first (the envelope's order), and none later than her own slack. The
    /// running mind and the action's members are stepping now. Filled into `into` (cleared), allocating nothing past
    /// its high-water mark.
    pub fn forecast(&self, action: Action, into: &mut Vec<Expected<K>>) {
        into.clear();
        let turn = |mind: &Mind<K>| mind.step.value().unwrap_or(Duration::ZERO) + mind.switch_in.value().unwrap_or(Duration::ZERO); // unwrap_or: an unmeasured step or switch is a cost not yet seen
        let stepping: Vec<K> = self.members(action).map(|mind| mind.mind).collect();
        let grain = self.situation.ready.iter().take(SLOTS).map(turn).max().unwrap_or(Duration::ZERO); // unwrap_or: nobody waiting, nothing to forecast
        for mind in self.situation.running.iter().chain(self.situation.ready.iter().take(SLOTS)).filter(|mind| stepping.contains(&mind.mind)) {
            into.push(Expected { mind: mind.mind, within: Duration::ZERO, spread: grain });
        }
        let mut waiting: Vec<&Mind<K>> = self.situation.ready.iter().take(SLOTS).filter(|mind| !stepping.contains(&mind.mind)).collect();
        waiting.sort_by_key(|mind| (mind.slack().is_none(), mind.slack())); // background work, with no bound, after every bounded waiter
        for (ahead, mind) in waiting.into_iter().enumerate() {
            let reached = grain * (ahead as u32 + 1); // lossless: at most SLOTS (64) waiters
            let within = mind.slack().map_or(reached, |slack| reached.min(slack)); // map_or: no bound, reached in turn
            into.push(Expected { mind: mind.mind, within, spread: grain });
        }
    }
}
