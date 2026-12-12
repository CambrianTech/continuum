//! Residency: who gives a shared pool's cells when a mind's step needs more than are free (UNIFIED-PAGING, "the pager
//! makes room"; card f3f7b030 slice b2). Joel, 2026-12-12: "The refusals are all errors in a system that is dynamic and
//! needs to fit"; "it has to calculate and shrink correctly, prioritize correctly. Give everything its time."
//!
//! A mind's window is her address space; the pool only decides which of her rows are resident. So a step never waits on
//! a refusal: the envelope sizes the deficit (what her step needs less what is free) and offers each other mind's oldest
//! rows, all she holds but her newest up to the deficit; a policy orders who gives by worth (the mind back on the Core last gives
//! first). A mind's oldest rows go before anyone's newer, and only the deficit moves, never a whole mind. Whoever gave
//! brings her rows back before her own next step (her fault names them), through the same decision.
//!
//! What it replaced (the M5 on 8b0ebb41cb, 2026-12-12 01:43-01:58Z): a refused bind handed whole minds off by copy,
//! 4,102 copies of 1.75 GB in 15 minutes, 3 resident turns.

use std::fmt::Debug;
use std::marker::PhantomData;
use std::num::NonZeroUsize;
use std::time::Duration;

use super::super::policy::{Choice, Policy, PolicyId};
use super::super::use_case::{Gate, UseCase, Violation};
use super::super::{Algorithms, Unknown};

/// A holder's index in [`Situation::holders`].
pub type Slot = u16;

/// A mind holding rows of the pool, as residency sees her.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Holder<K> {
    pub mind: K,
    /// Her rows resident in the pool, and the oldest position among them (what she gives first).
    pub held: u32,
    pub oldest: u32,
    /// She has a turn waiting for the Core (the lane will step her), and how long she has been without a step.
    pub ready: bool,
    pub idle: Duration,
    /// Her slack before her wait bound as the lane sees it (bound less what she has waited: aging shrinks it, so a mind
    /// waiting longer is more urgent); `None` when no bound applies to her.
    pub slack: Option<Duration>,
}

impl<K> Holder<K> {
    /// What she can give: every row she holds but her newest, the one her next step attends from.
    pub fn givable(&self) -> u32 {
        self.held.saturating_sub(1)
    }
}

/// A step that needs cells, and who holds the pool.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation<K> {
    /// The mind whose step needs them: she never gives to herself.
    pub stepping: K,
    /// Cells her step needs (her rows out coming back, and the step's new rows) and cells free now.
    pub need: u32,
    pub free: u32,
    pub holders: Vec<Holder<K>>,
}

impl<K: PartialEq> Situation<K> {
    /// The cells her step lacks.
    pub fn deficit(&self) -> u32 {
        self.need.saturating_sub(self.free)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// Her step fits as the pool stands.
    Fits,
    /// The holder in `slot` puts her `rows` oldest rows out to her storage.
    Shrink { slot: Slot, rows: u32 },
    /// Every other mind's rows together are less than the deficit: her step is larger than the pool, a sizing defect
    /// the pool's owner reports, never a wait.
    Unfit,
}

/// What a shrink did.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub asked: u32,
    pub freed: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Residency<K>(PhantomData<K>);

impl<K: Copy + Debug + PartialEq + Send + 'static> UseCase for Residency<K> {
    type Situation = Situation<K>;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "residency";

    fn envelope(situation: &Situation<K>, admissible: &mut Vec<Action>) -> Gate<Action> {
        let deficit = situation.deficit();
        if deficit == 0 {
            return Gate::Forced(Action::Fits);
        }
        let givers = || situation.holders.iter().take(usize::from(Slot::MAX)).enumerate().filter(|(_, holder)| holder.mind != situation.stepping && holder.givable() > 0);
        let available = givers().map(|(_, holder)| u64::from(holder.givable())).sum::<u64>();
        if available < u64::from(deficit) {
            return Gate::Forced(Action::Unfit);
        }
        admissible.extend(givers().map(|(slot, holder)| Action::Shrink { slot: slot as Slot, rows: holder.givable().min(deficit) }));
        Gate::Choose
    }

    fn constraint(outcome: &Outcome) -> Option<Violation> {
        (outcome.freed < outcome.asked).then_some(Violation { constraint: "cells freed of those asked", measured: f64::from(outcome.freed), limit: f64::from(outcome.asked) })
    }
}

/// The mind back on the Core last gives first, as an OS pages out the process it will run last: one with no turn
/// waiting before one the lane will step; among those waiting, the most slack before her wait bound (the lane's
/// priority with aging: the longer she has waited, the less she gives); then the longest without a step. The baseline
/// a learned order (cost per byte moved against when she steps) is measured against.
#[derive(Debug, Clone, Copy, Default)]
pub struct LastBack;

/// The baseline's name, the algorithm serving creates.
pub const LAST_BACK: &str = "last-back";

impl<K: Copy + Debug + PartialEq + Send + 'static> Policy<Residency<K>> for LastBack {
    fn id(&self) -> PolicyId {
        PolicyId { name: LAST_BACK, parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation<K>, admissible: &[Action]) -> Choice {
        let holder = |action: &Action| match action {
            Action::Shrink { slot, .. } => situation.holders.get(usize::from(*slot)),
            Action::Fits | Action::Unfit => None,
        };
        let index = admissible
            .iter()
            .enumerate()
            .filter_map(|(at, action)| holder(action).map(|holder| (at, holder)))
            .max_by_key(|(_, holder)| {
                // no bound on her wait is the least urgent there is
                let slack = match holder.slack {
                    Some(slack) => slack,
                    None => Duration::MAX,
                };
                (!holder.ready, slack, holder.idle)
            })
            .map(|(at, _)| at);
        match index {
            Some(index) => Choice { index, expected: None },
            None => Choice { index: 0, expected: None }, // the envelope offered no shrink: its one forced action
        }
    }
}

/// How many residency decisions are kept: one per shrink.
pub const DECISIONS: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1_023);

/// Residency's algorithms by name; the pool's owner creates the one its configuration names.
pub fn algorithms<K: Copy + Debug + PartialEq + Send + 'static>() -> Result<Algorithms<Residency<K>>, Unknown> {
    Algorithms::default().register(LAST_BACK, || Box::new(LastBack)) // cold: the registry is built once, with the pool
}

#[cfg(test)]
mod tests {
    use super::*;

    fn envelope(situation: &Situation<u8>) -> (Gate<Action>, Vec<Action>) {
        let mut admissible = Vec::new();
        let gate = <Residency<u8> as UseCase>::envelope(situation, &mut admissible);
        (gate, admissible)
    }

    fn holder(mind: u8, held: u32, ready: bool, idle_s: u64) -> Holder<u8> {
        Holder { mind, held, oldest: 0, ready, idle: Duration::from_secs(idle_s), slack: None }
    }

    // what this catches (the M5, 2026-12-12 01:43-01:58Z: 4,102 whole-mind copies in 15 min): a step short of cells
    // refused or answered by moving whole minds. The deficit alone is offered, from others' oldest rows, never hers;
    // the mind back last gives first; a deficit no one can cover is a sizing defect, not a wait.
    #[test]
    fn a_step_short_of_cells_takes_only_the_deficit_from_the_mind_back_last() {
        let situation = Situation { stepping: 1, need: 900, free: 400, holders: vec![holder(1, 5_000, true, 0), holder(2, 3_000, true, 2), holder(3, 300, false, 60), holder(4, 8_000, false, 600)] };
        assert_eq!(situation.deficit(), 500);
        let (gate, admissible) = envelope(&situation);
        assert_eq!(gate, Gate::Choose);
        assert_eq!(admissible, vec![Action::Shrink { slot: 1, rows: 500 }, Action::Shrink { slot: 2, rows: 299 }, Action::Shrink { slot: 3, rows: 500 }], "never the stepping mind, at most the deficit, never a holder's newest row");
        let chosen = LastBack.choose(&situation, &admissible);
        assert_eq!(admissible[chosen.index], Action::Shrink { slot: 3, rows: 500 }, "no turn waiting and idle longest gives first");
        // among minds the lane will step, the one with the most slack gives: aging makes a long waiter keep her rows
        let waiting = Situation { holders: vec![holder(1, 5_000, true, 0), Holder { slack: Some(Duration::from_millis(200)), ..holder(2, 3_000, true, 90) }, Holder { slack: Some(Duration::from_secs(4)), ..holder(3, 3_000, true, 1) }], ..situation.clone() };
        let (_, offered) = envelope(&waiting);
        assert_eq!(offered[LastBack.choose(&waiting, &offered).index], Action::Shrink { slot: 2, rows: 500 }, "the mind nearest her bound keeps her rows");
        let fits = Situation { free: 900, ..situation.clone() };
        assert_eq!(envelope(&fits).0, Gate::Forced(Action::Fits));
        let unfit = Situation { need: 20_000, ..situation };
        assert_eq!(envelope(&unfit).0, Gate::Forced(Action::Unfit), "more than every other mind holds: a defect named, never a wait");
    }
}
