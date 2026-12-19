//! Her working memory as a cache: whether her view keeps appending or collapses what she stopped using, and from
//! where (CONTINUUM-ENGINE section 6, "One object, one decision, one cost"; Joel, 2026-12-13: "Every personas mind
//! must optimize its own rag or it's going to fall apart"; "Cache might be fighting too if they're not working
//! together").
//!
//! One decision replaces four deciders that priced her context from four pictures (admission's threshold, the start's
//! depth, the overflow rule, the eviction rule). Her view publishes every item it holds and this act's arrivals, in
//! order; the engine reuses every token before the first changed one, so collapsing a sent item re-prefills everything
//! after it, and collapsing an unsent arrival costs nothing. Admission and eviction are one action on different items.
//!
//! Every cost is in prefill tokens, from her one cost model (`continuum_context::price::ActTime`, handed in as
//! [`Situation::hold`]): holding a token costs `hold` prefill tokens every act; a collapsed item she asks for again
//! re-sends its whole at her measured chance per act (`rereads`). Over her measured epoch life `life` (acts), an
//! item is worth collapsing when holding what it frees costs more than its expected re-reads. The receipt that made
//! this law: Aiko, the M5, 2026-12-13, held a 400k-token `pr-checks` result whole 25 acts after she read it, and
//! decode at 600k+ context ran 7.5 tok/s against 40 shallow.

use std::time::Duration;

use super::super::policy::{Choice, Policy, PolicyId};
use super::super::use_case::{Gate, UseCase, Violation};

/// An item's index in [`Situation::items`], in view order (oldest first).
pub type Slot = u32;

/// One item her view holds or is about to append, sized in the caller's tokens.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Held {
    /// Its whole.
    pub tokens: u32,
    /// What it costs collapsed (its summary, else its pointer); equal to `tokens` when it cannot collapse.
    pub collapsed: u32,
    /// Her measured chance per act of asking for it again at its age; `None` where nothing measured that age.
    pub hazard: Option<f64>,
    /// Whether a collapse may take it.
    pub guard: Guard,
    /// Whether the engine already holds it.
    pub standing: Standing,
}

/// Whether a collapse may take an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Guard {
    /// Her newest, or her work in hand: never collapsed (codec invariant 2).
    Protected,
    /// A collapse may take it, when it pays or her view must fit.
    Open,
    /// Any re-lay from a cut at or before it drops it: nothing offers it any more, or a later version superseded it.
    /// Never a choice, so a cut takes it before it weighs anything else.
    Gone,
}

/// Whether the engine already holds an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Standing {
    /// Already sent: changing it re-prefills everything after it.
    Sent,
    /// An arrival this act appends.
    Arriving,
}

impl Held {
    fn frees(&self) -> u32 {
        self.tokens.saturating_sub(self.collapsed)
    }
}

/// What holding one token costs her an act, as her measured act-time lines give it at any context: the seconds one held
/// token adds to an act, over the seconds one prefill token costs at the context held. A cut changes the context it
/// is priced at, so the decision reads the price at what each cut leaves, never once before it (Atlas, the M5,
/// 2026-12-19: a collapse priced at 653k held re-prefilled 380,790 tokens in 2,965 s, and the next act, priced at what
/// it left, collapsed again to 66,731).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Holding {
    /// Seconds one held token adds to one act.
    pub per_token_s: f64,
    /// Prefill seconds per token by context held: `intercept + slope x context`.
    pub prefill_intercept_s: f64,
    pub prefill_slope_s: f64,
}

impl Holding {
    /// Prefill tokens one held token costs an act at `held` tokens of context; `None` where her lines price a prefill
    /// token at no time or holding at none: no trade was measured there.
    pub fn at(&self, held: u64) -> Option<f64> {
        let prefill = self.prefill_intercept_s + self.prefill_slope_s * held as f64;
        (prefill > 0.0 && self.per_token_s > 0.0).then(|| self.per_token_s / prefill)
    }
}

/// Her view at one act.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation {
    pub items: Vec<Held>,
    /// What holding costs her, by the context held (her act-time lines); `None` when unpriced.
    pub hold: Option<Holding>,
    /// Her measured epoch life in acts; `None` before one was measured.
    pub life: Option<f64>,
    /// The most her view may hold this act (her grants and the room no claim took).
    pub allowed: u32,
    /// The first item a start cannot lay down as it stands (a superseded version, a retired notice, a block no source
    /// renders again): any collapse re-prefills from here at the latest. `items.len()` when every item lays down again.
    pub relaid_from: Slot,
}

impl Situation {
    /// What her view holds now, every item whole as it stands.
    pub fn held(&self) -> u64 {
        self.items.iter().map(|item| u64::from(item.tokens)).sum()
    }

    /// Whether her view holds more than she may hold.
    pub fn over(&self) -> bool {
        self.held() > u64::from(self.allowed)
    }

    /// Whether collapsing `item` is shown to pay over her epoch life: holding what it frees costs more than re-reading
    /// its whole. A missing measurement (unpriced holding, no epoch life, no re-read chance at its age) shows nothing:
    /// never a default that decides for her (Joel, 2026-12-13: "It's usually missing information or defaulting").
    fn worth(&self, item: &Held, hold: Option<f64>) -> bool {
        match item.guard {
            Guard::Protected => return false,
            Guard::Gone => return item.frees() > 0,
            Guard::Open if item.frees() == 0 => return false,
            Guard::Open => {}
        }
        // each measurement it needs, named: one missing shows nothing
        let Some(hold) = hold else { return false };
        let Some(life) = self.life else { return false };
        let Some(hazard) = item.hazard else { return false };
        hold * f64::from(item.frees()) * life > hazard * f64::from(item.tokens) * life
    }

    /// The items `Collapse { from }` collapses, in order: every one at or after `from` shown worth collapsing, then, while
    /// her view is still over what she may hold, the oldest of the rest after `from` until it fits (goal 7: shrink
    /// oldest first, her newest last). Everything after the cut re-prefills either way; which of it collapses is what she
    /// keeps whole.
    pub fn collapses(&self, from: Slot) -> Vec<Slot> {
        // Holding is priced at the context the cut leaves. A smaller context prices holding no lower on her lines, so
        // each pass only adds items: at most one pass an item, ending when a pass adds none.
        let mut chosen = self.collapses_at(from, self.hold.and_then(|hold| hold.at(self.held())), &[]);
        for _ in 0..self.items.len() {
            let left = self.held() - chosen.iter().map(|slot| u64::from(self.items[*slot as usize].frees())).sum::<u64>();
            let next = self.collapses_at(from, self.hold.and_then(|hold| hold.at(left)), &chosen);
            if next.len() == chosen.len() {
                break;
            }
            chosen = next;
        }
        chosen
    }

    /// The price of holding at the context `Collapse { from }` leaves.
    fn hold_after(&self, from: Slot) -> Option<f64> {
        let frees: u64 = self.collapses(from).iter().map(|slot| u64::from(self.items[*slot as usize].frees())).sum();
        self.hold?.at(self.held() - frees)
    }

    /// One pass of [`Self::collapses`] with holding priced at `hold`: `already` and every item at or after `from` worth
    /// collapsing at that price, then the oldest of the rest until her view fits.
    fn collapses_at(&self, from: Slot, hold: Option<f64>, already: &[Slot]) -> Vec<Slot> {
        let after = || self.items.iter().enumerate().skip(from as usize);
        let mut chosen: Vec<Slot> = after().filter(|(slot, item)| already.contains(&(*slot as Slot)) || self.worth(item, hold)).map(|(slot, _)| slot as Slot).collect();
        let mut held = self.held() - chosen.iter().map(|slot| u64::from(self.items[*slot as usize].frees())).sum::<u64>();
        for (slot, item) in after() {
            if held <= u64::from(self.allowed) {
                break;
            }
            if item.guard == Guard::Open && item.frees() > 0 && !chosen.contains(&(slot as Slot)) {
                chosen.push(slot as Slot);
                held -= u64::from(item.frees());
            }
        }
        chosen.sort_unstable();
        chosen
    }

    /// What `Collapse { from }` frees and re-prefills, in tokens: the first collapsed item and every sent item after it,
    /// at the level each will then be.
    pub fn priced(&self, from: Slot) -> Collapsing {
        let lowered: Vec<Lowered> = self.collapses(from).into_iter().map(|slot| Lowered { slot, rungs: 1, tokens: self.items[slot as usize].collapsed }).collect();
        self.priced_at(&lowered)
    }

    /// What lowering exactly `lowered` (in view order), each to the size it names, frees and re-prefills.
    pub fn priced_at(&self, lowered: &[Lowered]) -> Collapsing {
        let Some(first) = lowered.first() else {
            return Collapsing { frees: 0, reprefills: 0, rereads: Some(0.0) };
        };
        let mut frees = 0u64;
        let mut rereads = Some(0.0);
        let mut reprefills = 0u64;
        for (slot, item) in self.items.iter().enumerate().skip(first.slot.min(self.relaid_from) as usize) {
            let to = lowered.iter().find(|lowered| lowered.slot as usize == slot).map(|lowered| lowered.tokens);
            if let Some(to) = to {
                frees += u64::from(item.tokens.saturating_sub(to));
                // An unmeasured re-read chance leaves the re-reads unknown, never zero.
                rereads = rereads.zip(item.hazard).map(|(sum, hazard)| sum + hazard * f64::from(item.tokens));
            }
            if item.standing == Standing::Sent {
                reprefills += u64::from(to.unwrap_or(item.tokens)); // unwrap_or: an item not lowered re-prefills whole
            }
        }
        Collapsing { frees, reprefills, rereads }
    }

    /// Her view once exactly `lowered` are lowered and sent: each at the size it names, able to go on to `further`'s
    /// next size below it (nothing further to free where it has none), every item held by the engine, every item
    /// laid down again as it stands.
    fn lowered(&self, lowered: &[Lowered], further: &dyn Fn(Slot, u8) -> Option<u32>) -> Situation {
        let items = self
            .items
            .iter()
            .enumerate()
            .map(|(slot, item)| match lowered.iter().find(|lowered| lowered.slot as usize == slot) {
                Some(at) => Held { tokens: at.tokens, collapsed: further(at.slot, at.rungs).map_or(at.tokens, |next| next.min(at.tokens)), standing: Standing::Sent, ..*item }, // map_or: at its last level it stays as it is
                None => Held { standing: Standing::Sent, ..*item },
            })
            .collect();
        Situation { items, relaid_from: Slot::try_from(self.items.len()).unwrap_or(Slot::MAX), ..self.clone() } // unwrap_or: past u32 items every item lays down again
    }

    /// Net prefill tokens `Collapse { from }` saves over her epoch life; `None` unpriced or unmeasured.
    pub fn saving(&self, from: Slot) -> Option<f64> {
        let (hold, life) = (self.hold_after(from)?, self.life?);
        let c = self.priced(from);
        Some((hold * c.frees as f64 - c.rereads?) * life - c.reprefills as f64)
    }
}

/// What one collapse frees and costs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Collapsing {
    pub frees: u64,
    /// Tokens re-prefilled once.
    pub reprefills: u64,
    /// Tokens she is expected to re-send per act by asking again; `None` when an item it collapses has no measured
    /// re-read chance.
    pub rereads: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Action {
    /// Keep appending.
    Keep,
    /// Collapse every item at or after `from` worth collapsing ([`Situation::collapses`]).
    Collapse { from: Slot },
    /// Over what she may hold with no cut that fits: every item collapsible, her newest and her work in hand at their
    /// summary with a handle she can expand (goal 7's one exception). Never a refusal: what does not fit whole fits
    /// collapsed (Joel, 2026-12-13: "The refusals I told you were the wrong idea").
    Fit,
}

/// What followed: what the act re-prefilled, what her view held after, the re-reads of collapsed items over the epoch,
/// and her act's seconds.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Outcome {
    pub reprefilled: u64,
    pub held: u64,
    pub allowed: u32,
    pub rereads: u32,
    pub act: Duration,
}

/// The decision as a use case.
#[derive(Debug, Clone, Copy)]
pub struct Start;

impl Start {
    /// The priced policy's action in `situation`, through the envelope: one decision. It never defers: with nothing
    /// admissible the envelope forces [`Action::Fit`].
    pub fn priced(situation: &Situation) -> Action {
        let mut admissible = Vec::new();
        match Self::envelope(situation, &mut admissible) {
            Gate::Choose => match admissible.get(Priced.choose(situation, &admissible).index) {
                Some(action) => *action,
                None => Action::Fit,
            },
            Gate::Forced(action) => action,
            Gate::Defer(_) => Action::Fit,
        }
    }

    /// The decision carried to its end, which is what her view does this act: decide, lower what was chosen on a
    /// working copy, decide again on what that leaves, until it keeps. A cut makes her context smaller, a smaller
    /// context prices holding higher, and the next decision can then cut items the first left whole, before the
    /// first cut as well as after it (Codex's cases, 2026-12-19), or take an item it already lowered down to its
    /// NEXT level (Aris, the M5, 2026-12-19: 305 items lowered at 16:47:50Z, 321 again on her next act at
    /// 16:53:57Z; an item priced only at the level below the one it holds has another below that). Every one of
    /// those is made now, at one re-prefill. `further(slot, n)` is what the item costs `n` levels below the one its
    /// `collapsed` names, `None` past its last. Each pass makes at least one item strictly smaller, so it ends.
    pub fn settled(situation: &Situation, further: &dyn Fn(Slot, u8) -> Option<u32>) -> Settled {
        let mut lowered: Vec<Lowered> = Vec::new();
        let mut view = situation.clone();
        // One level further for `slot`, where it has one: whether it got smaller.
        let lower = |lowered: &mut Vec<Lowered>, view: &Situation, slot: Slot| {
            let (held, to) = (view.items[slot as usize].tokens, view.items[slot as usize].collapsed);
            if to >= held {
                return false;
            }
            match lowered.iter_mut().find(|lowered| lowered.slot == slot) {
                Some(at) => (at.rungs, at.tokens) = (at.rungs.saturating_add(1), to),
                None => lowered.push(Lowered { slot, rungs: 1, tokens: to }),
            }
            true
        };
        let slots = || 0..Slot::try_from(situation.items.len()).unwrap_or(Slot::MAX); // unwrap_or: past u32 items, the first u32
        let mut fit = false;
        loop {
            let taken = match Self::priced(&view) {
                Action::Keep => break,
                Action::Collapse { from } => view.collapses(from),
                // No cut fits: every item goes to its next level, her newest and her work in hand included; then,
                // while she is still over, her oldest open item one level further at a time until she fits or
                // nothing has a level left (Codex's case, 2026-12-19: one item 100 -> 60 -> 10 under 30 allowed was
                // left at 60 by a fit that stopped at the first level).
                Action::Fit if !fit => {
                    fit = true;
                    slots().collect()
                }
                Action::Fit => slots().find(|slot| view.items[*slot as usize].guard == Guard::Open && view.items[*slot as usize].frees() > 0).into_iter().collect(),
            };
            let mut smaller = false;
            for slot in taken {
                smaller |= lower(&mut lowered, &view, slot);
            }
            if !smaller {
                break;
            }
            lowered.sort_unstable_by_key(|lowered| lowered.slot);
            view = situation.lowered(&lowered, further);
        }
        let cost = situation.priced_at(&lowered);
        match (fit, lowered.first()) {
            (true, _) => Settled { action: Action::Fit, cost, lowered },
            (false, Some(first)) => Settled { action: Action::Collapse { from: first.slot }, cost, lowered },
            (false, None) => Settled { action: Action::Keep, cost, lowered },
        }
    }
}

/// One item a settled decision lowers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lowered {
    pub slot: Slot,
    /// How many levels down from the one it holds: 1 is the level its `collapsed` names.
    pub rungs: u8,
    /// What it costs there.
    pub tokens: u32,
}

/// A decision carried to its end ([`Start::settled`]).
#[derive(Debug, Clone, PartialEq)]
pub struct Settled {
    /// `Keep`, `Collapse` from the first slot it lowers, or `Fit`.
    pub action: Action,
    /// Exactly the items it lowers, in view order, each with how far; empty for `Keep`.
    pub lowered: Vec<Lowered>,
    /// What it frees and re-prefills, against her view as it stood.
    pub cost: Collapsing,
}

impl UseCase for Start {
    type Situation = Situation;
    type Action = Action;
    type Outcome = Outcome;
    const NAME: &'static str = "start";

    /// `Keep` while her view fits what she may hold; every cut point with something worth collapsing at or after it.
    /// Over what she may hold, only cuts that bring her under; none such forces [`Action::Fit`], never a deferral.
    fn envelope(situation: &Situation, admissible: &mut Vec<Action>) -> Gate<Action> {
        let held = situation.held();
        let over = situation.over();
        if !over {
            admissible.push(Action::Keep);
        }
        let named = Slot::try_from(situation.items.len()).unwrap_or(Slot::MAX); // unwrap_or: past u32 items, the first u32 are cut points
        let mut last_first = None;
        for from in 0..named {
            let Some(&first) = situation.collapses(from).first() else { break };
            // Cuts that collapse the same items are one action: offered at its first item.
            if last_first == Some(first) {
                continue;
            }
            last_first = Some(first);
            if !over || held - situation.priced(from).frees <= u64::from(situation.allowed) {
                admissible.push(Action::Collapse { from: first });
            }
        }
        if admissible.is_empty() {
            return Gate::Forced(Action::Fit);
        }
        Gate::Choose
    }

    /// Her view held more than she may hold after the decision.
    fn constraint(outcome: &Outcome) -> Option<Violation> {
        (outcome.held > u64::from(outcome.allowed)).then(|| Violation { constraint: "her view within what she may hold (tokens)", measured: outcome.held as f64, limit: f64::from(outcome.allowed) })
    }
}

/// The priced policy: the admissible cut with the largest net saving over her epoch life; `Keep` when none saves.
/// Unpriced or unmeasured, `Keep` where admissible, else the first cut: oldest first (goal 7).
#[derive(Debug, Clone, Copy, Default)]
pub struct Priced;

/// Its name, as records and selection know it.
pub const PRICED: &str = "priced";

impl Policy<Start> for Priced {
    fn id(&self) -> PolicyId {
        PolicyId { name: PRICED, parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation, admissible: &[Action]) -> Choice {
        let value = |action: &Action| match action {
            Action::Keep => Some(0.0),
            Action::Collapse { from } => situation.saving(*from),
            Action::Fit => None,
        };
        let best = admissible
            .iter()
            .enumerate()
            .filter_map(|(index, action)| value(action).map(|saving| (index, saving)))
            .max_by(|a, b| a.1.total_cmp(&b.1));
        match best {
            Some((index, saving)) => Choice { index, expected: Some(saving) },
            // Unpriced: keep when offered, else the first cut (oldest first, goal 7).
            None => match admissible.iter().position(|action| *action == Action::Keep) {
                Some(index) => Choice { index, expected: None },
                None => Choice { index: 0, expected: None },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(tokens: u32, collapsed: u32, hazard: f64) -> Held {
        Held { tokens, collapsed, hazard: Some(hazard), guard: Guard::Open, standing: Standing::Sent }
    }

    fn choose(situation: &Situation) -> Action {
        Start::priced(situation)
    }

    /// Aiko's #general view on the M5, 2026-12-13: her head, older work, a 400k-token pr-checks result she stopped
    /// reading, the acts after it, her newest. Held at 0.066 prefill tokens a held token an act, over a 25-act epoch.
    /// Holding at one price whatever the context: a prefill token at one second, flat.
    fn flat(rate: f64) -> Holding {
        Holding { per_token_s: rate, prefill_intercept_s: 1.0, prefill_slope_s: 0.0 }
    }

    fn aiko(hold: Option<f64>) -> Situation {
        let hold = hold.map(flat);
        Situation {
            items: vec![
                Held { tokens: 20_000, collapsed: 20_000, hazard: None, guard: Guard::Open, standing: Standing::Sent },
                held(30_000, 2_000, 0.1),
                held(400_000, 300, 0.001),
                held(6_000, 200, 0.05),
                Held { tokens: 3_000, collapsed: 100, hazard: Some(0.2), guard: Guard::Protected, standing: Standing::Arriving },
            ],
            hold,
            life: Some(25.0),
            allowed: 1_000_000,
            relaid_from: 5,
        }
    }

    // what this catches: a cluttered working memory kept because the window has room (the receipt in the module doc).
    // Priced, the cold 400k result is collapsed from its own slot, re-prefilling only what follows it, while the item
    // she re-reads often and her newest stay whole; unpriced, a view that fits keeps appending.
    #[test]
    fn a_cold_item_is_evicted_from_its_own_slot_when_holding_is_priced() {
        let priced = aiko(Some(0.066));
        assert_eq!(choose(&priced), Action::Collapse { from: 2 });
        let c = priced.priced(2);
        assert_eq!((c.frees, c.reprefills), (399_700 + 5_800, 300 + 200), "the cold 6k after it goes too; only the stubs re-prefill");
        assert!(!priced.collapses(0).contains(&1), "a 30k item she re-reads at 0.1 an act is held whole (3,000 a act re-sent against 1,848 held)");
        assert_eq!(choose(&aiko(None)), Action::Keep);
        // A block before the cut a start cannot lay down again re-prefills everything from it.
        let relaid = Situation { relaid_from: 1, ..priced };
        assert_eq!(relaid.priced(2).reprefills, 30_000 + 300 + 200, "the 30k she holds whole re-prefills too");
    }

    // what this catches: a collapse that is not final. Atlas, the M5, 2026-12-19: Collapse{from: 5} at 13:06:38Z cost a
    // 2,965 s turn re-prefilling 380,790 tokens, and his next act (13:56:04Z) collapsed again to 66,731; Aiko the same at
    // 14:03:14Z and 14:06:29Z. Whatever her lines, the view a settled decision leaves decides Keep on the same inputs,
    // and a budget that genuinely shrank still cuts.
    #[test]
    fn a_settled_collapse_leaves_a_view_that_keeps() {
        let last = |_: Slot, _: u8| None;
        let left = |situation: &Situation| {
            let settled = Start::settled(situation, &last);
            assert!(matches!(settled.action, Action::Collapse { .. }), "it collapses: {settled:?}");
            situation.lowered(&settled.lowered, &last)
        };
        // Control: holding at one price whatever the context.
        let before = aiko(Some(0.066));
        assert_eq!(choose(&left(&before)), Action::Keep, "the same inputs: one collapse is final");
        // Her lines: prefill seconds per token in proportion to the context held (a line through the origin, where a
        // cut moves the price most), 0.066 at the 459k she holds.
        let context = before.held() as f64;
        let lines = Situation { hold: Some(Holding { per_token_s: 0.066 * context, prefill_intercept_s: 0.0, prefill_slope_s: 1.0 }), ..before };
        assert!(Start::settled(&lines, &last).lowered.iter().any(|lowered| lowered.slot == 1), "the 30k she re-reads at 0.1 an act goes in the SAME cut: at the context it leaves, holding it costs more than re-reading it");
        let kept = left(&lines);
        assert_eq!(choose(&kept), Action::Keep, "the price at what the cut left finds nothing more: never a second re-prefill");
        // What she may hold really fell below what the collapse left.
        let squeezed = Situation { allowed: (kept.held() / 2) as u32, ..kept };
        assert!(matches!(choose(&squeezed), Action::Collapse { .. } | Action::Fit), "a changed budget still cuts");
        // Codex's counterexamples (2026-12-19, reviews of 7fe05dd6d5 and 5bd987fbdd): over what she may hold, a forced
        // cut after a slot leaves a view priced higher, whose next decision cuts BEFORE it; in the second the two cuts
        // are not the items of any single `from`. Both settle in one cut.
        let forced = |items: Vec<Held>, allowed, life, per_token_s| Situation {
            items,
            hold: Some(Holding { per_token_s, prefill_intercept_s: 0.0, prefill_slope_s: 1.0 }),
            life: Some(life),
            allowed,
            relaid_from: 4,
        };
        let first = forced(vec![held(11, 2, 0.4), held(24, 2, 0.4), held(28, 6, 0.2), held(29, 2, 0.6)], 53, 2.0, 19.0);
        assert_eq!(choose(&left(&first)), Action::Keep, "a forced cut never unlocks an earlier one on the next act");
        let second = forced(vec![held(11, 6, 0.3), held(13, 2, 0.4), held(19, 6, 0.6), held(14, 1, 0.7)], 52, 7.0, 27.0);
        let kept = left(&second);
        assert_eq!(choose(&kept), Action::Keep, "the union of both cuts is made at once");
        assert!(!kept.over(), "and she fits");
        // Aris's case: an item holds a level below its summary. Lowered to its summary, the smaller context prices
        // holding it there higher than re-reading it, so it goes on to its pointer in the SAME decision, and the view
        // that leaves keeps with that level known.
        let pointer = |slot: Slot, below: u8| (slot == 1 && below == 1).then_some(20);
        let settled = Start::settled(&lines, &pointer);
        assert_eq!(settled.lowered.iter().find(|lowered| lowered.slot == 1), Some(&Lowered { slot: 1, rungs: 2, tokens: 20 }), "summary then pointer, at once");
        assert_eq!(choose(&lines.lowered(&settled.lowered, &pointer)), Action::Keep, "nothing left for her next act to lower");
        // Codex's fit case (review of 99e8f693a8): one sent item 100 -> 60 -> 10 under 30 allowed. No cut fits at its
        // first level, so the fit goes on down the item's levels until she fits, in the one relay.
        let tight = Situation { items: vec![Held { tokens: 100, collapsed: 60, hazard: Some(0.0), guard: Guard::Open, standing: Standing::Sent }], hold: Some(Holding { per_token_s: 19.0, prefill_intercept_s: 0.0, prefill_slope_s: 1.0 }), life: Some(2.0), allowed: 30, relaid_from: 1 };
        let ten = |_: Slot, below: u8| (below == 1).then_some(10);
        let settled = Start::settled(&tight, &ten);
        assert_eq!((settled.action, settled.lowered.as_slice()), (Action::Fit, &[Lowered { slot: 0, rungs: 2, tokens: 10 }][..]));
        assert!(!tight.lowered(&settled.lowered, &ten).over(), "she fits after the one relay");
        // Her newest goes to its summary under a fit and no further: a protected item is never taken past it.
        let guarded = Situation { items: vec![Held { guard: Guard::Protected, ..tight.items[0] }], ..tight.clone() };
        assert_eq!(Start::settled(&guarded, &ten).lowered, vec![Lowered { slot: 0, rungs: 1, tokens: 60 }]);
    }

    // what this catches: admission and eviction deciding apart (a result admitted whole, then collapsed at the next
    // start: one re-prefill for nothing). An unsent arrival collapses at no re-prefill, so a cold oversized arrival is
    // admitted collapsed the act it arrives.
    #[test]
    fn an_unsent_arrival_collapses_without_a_re_prefill() {
        let mut situation = aiko(Some(0.066));
        situation.items.truncate(2);
        situation.items.push(Held { standing: Standing::Arriving, ..held(400_000, 300, 0.001) });
        situation.items.push(Held { tokens: 3_000, collapsed: 100, hazard: Some(0.2), guard: Guard::Protected, standing: Standing::Arriving });
        assert_eq!(situation.priced(2).reprefills, 0);
        assert_eq!(choose(&situation), Action::Collapse { from: 2 });
    }

    // what this catches: a cut lowering her oldest item for room that an item already gone gives back by itself
    // (Codex's fixture on e89e28ae49: 1k, a superseded 20k, its latest 20k and her newest 1k under 30k allowed lowered
    // the 1k first, oldest first, when dropping the superseded version alone fits her).
    #[test]
    fn what_a_re_lay_drops_anyway_is_taken_before_anything_is_lowered() {
        let open = |tokens| Held { tokens, collapsed: 30, hazard: None, guard: Guard::Open, standing: Standing::Sent };
        let gone = Held { tokens: 20_000, collapsed: 0, hazard: Some(0.0), guard: Guard::Gone, standing: Standing::Sent };
        let newest = Held { tokens: 1_000, collapsed: 1_000, hazard: None, guard: Guard::Protected, standing: Standing::Sent };
        let situation = |allowed| Situation { items: vec![open(1_000), gone, open(20_000), newest], hold: None, life: None, allowed, relaid_from: 4 };
        let settled = Start::settled(&situation(30_000), &|_, _| None);
        assert_eq!((settled.action, settled.lowered.as_slice()), (Action::Collapse { from: 1 }, &[Lowered { slot: 1, rungs: 1, tokens: 0 }][..]));
        let settled = Start::settled(&situation(10_000), &|_, _| None);
        assert_eq!(settled.lowered.iter().map(|lowered| lowered.slot).collect::<Vec<_>>(), vec![0, 1, 2], "past what it gives back, unpriced, oldest first as before: {:?}", settled.action);
    }

    // what this catches: a view over what she may hold kept, cut where the cut does not bring it under, or refused.
    // Only cuts that fit are offered; with none, every item collapses, her newest to its summary: never a refusal.
    #[test]
    fn an_overflow_is_cut_to_fit_or_deferred() {
        let mut situation = aiko(None);
        situation.allowed = 100_000;
        let mut admissible = Vec::new();
        assert_eq!(Start::envelope(&situation, &mut admissible), Gate::Choose);
        assert!(!admissible.contains(&Action::Keep));
        assert_eq!(choose(&situation), Action::Collapse { from: 1 }, "unpriced, the first cut: oldest first");
        assert_eq!(situation.collapses(1), vec![1, 2], "only until she fits: the 6k before her newest stays whole");
        situation.items.iter_mut().for_each(|item| item.guard = Guard::Protected);
        let mut admissible = Vec::new();
        assert_eq!(Start::envelope(&situation, &mut admissible), Gate::Forced(Action::Fit));
    }
}
