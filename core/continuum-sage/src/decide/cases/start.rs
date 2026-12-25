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
//! re-sends its whole at her measured chance per act (`rereads`). An item is worth collapsing when holding what it
//! frees costs more an act than its expected re-reads. The receipt that made this law: Aiko, the M5, 2026-12-13, held
//! a 400k-token `pr-checks` result whole 25 acts after she read it, and decode at 600k+ context ran 7.5 tok/s against
//! 40 shallow.
//!
//! **A re-lay is taken once holding can have paid for it, never on a predicted life.** Collapsing what she has sent
//! costs one re-prefill now; holding it costs a little every act, for a number of acts nobody knows. That is renting
//! against buying with no known end, and it needs no prediction: buy once the rent paid comes to the price. So a
//! re-lay is worth its re-prefill once what it would save her each act, over the acts she has held her view as it was
//! last laid down ([`Situation::acts`]: everything a re-lay frees she has held since then at most), comes to what it
//! re-prefills. The horizon before this was her last closed epoch's length, one sample: 2,384 acts (Aiko) and 447
//! (Aris) on the M5, 2026-12-24, so re-prefilling 65,822 tokens to free 24,670 (22:45:45Z, 38 minutes after her last
//! collapse), 15,623 to free 3,602 (21:50:53Z, 9 minutes after hers) and 7,207 to free 14,398 one act after a collapse
//! (22:53:45Z) all read as paying.

use std::time::Duration;

use super::super::policy::{Choice, Policy, PolicyId};
use super::super::use_case::{Gate, UseCase, Violation};

/// An item's index in [`Situation::items`], in view order (oldest first).
pub type Slot = u32;

/// One item of her view as a re-lay lays it down, sized in the caller's tokens.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Held {
    /// What it holds once laid down again at the level her view holds it.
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

/// Where the engine can take her context up again when her prompt changes before its end.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Resume {
    /// At the changed token itself: an attention-only context is cut there.
    Anywhere,
    /// Only where a checkpoint of her state stands, each named by the slot it stands before, ascending: a hybrid
    /// mind's recurrent state cannot be cut, so a change re-prefills from the last checkpoint at or before it, and
    /// from her head when none is (Aris, the M5, 2026-12-19: five cuts within two blocks of her end, each priced at
    /// about 310 tokens of re-prefill, re-read 1,796 to 14,486; twice back to the same 75,527).
    Checkpoints(Vec<Slot>),
}

impl Resume {
    /// The slot her context is taken up from when it changes at `from`.
    fn from(&self, from: Slot) -> Slot {
        match self {
            Self::Anywhere => from,
            Self::Checkpoints(at) => at.iter().copied().filter(|at| *at <= from).max().unwrap_or(0), // unwrap_or: no checkpoint at or before it, so from her head
        }
    }
}

/// Her view at one act, as two measured pictures: what she holds now, and what a re-lay lowering nothing would lay
/// down (`items`). They differ, and only the second is what any collapse starts from: a re-lay drops what nothing
/// offers any more and every superseded version, and lays a repeat or a paged read down as its whole (Aiko, the M5,
/// 2026-12-19 19:52:17Z: a collapse predicted to leave 66,595 tokens of a 156,689-token view left 193,329, because
/// the items were priced as she held them).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Situation {
    /// What a re-lay lowering nothing lays down, in its order.
    pub items: Vec<Held>,
    /// What her view holds now, this act's arrivals included: what `Keep` holds.
    pub now: u64,
    /// What holding costs her, by the context held (her act-time lines); `None` when unpriced.
    pub hold: Option<Holding>,
    /// Acts she holds her view as it was last laid down, this one included, on her one clock: how long holding what a
    /// re-lay frees can have cost her (the module doc).
    pub acts: u64,
    /// The most her view may hold this act (her grants and the room no claim took).
    pub allowed: u32,
    /// The first item a start cannot lay down as it stands (a superseded version, a retired notice, a block no source
    /// renders again): any collapse re-prefills from here at the latest. `items.len()` when every item lays down again.
    pub relaid_from: Slot,
    /// Where the engine can take her context up again.
    pub resume: Resume,
}

impl Situation {
    /// What her view holds now: what `Keep` holds.
    pub fn held(&self) -> u64 {
        self.now
    }

    /// What a re-lay lowering nothing holds.
    pub fn relaid(&self) -> u64 {
        self.items.iter().map(|item| u64::from(item.tokens)).sum()
    }

    /// Whether her view holds more than she may hold.
    pub fn over(&self) -> bool {
        self.held() > u64::from(self.allowed)
    }

    /// Whether collapsing `item` is shown to pay an act: holding what it frees costs more than re-reading its whole at
    /// her measured chance. A missing measurement (unpriced holding, no re-read chance at its age) shows nothing: never
    /// a default that decides for her (Joel, 2026-12-13: "It's usually missing information or defaulting").
    fn worth(&self, item: &Held, hold: Option<f64>) -> bool {
        if item.guard == Guard::Protected || item.frees() == 0 {
            return false;
        }
        // each measurement it needs, named: one missing shows nothing
        let Some(hold) = hold else { return false };
        let Some(hazard) = item.hazard else { return false };
        hold * f64::from(item.frees()) > hazard * f64::from(item.tokens)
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
            let left = self.relaid() - chosen.iter().map(|slot| u64::from(self.items[*slot as usize].frees())).sum::<u64>();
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
        self.hold?.at(self.relaid() - frees)
    }

    /// One pass of [`Self::collapses`] with holding priced at `hold`: `already` and every item at or after `from` worth
    /// collapsing at that price, then the oldest of the rest until her view fits.
    fn collapses_at(&self, from: Slot, hold: Option<f64>, already: &[Slot]) -> Vec<Slot> {
        let after = || self.items.iter().enumerate().skip(from as usize);
        let mut chosen: Vec<Slot> = after().filter(|(slot, item)| already.contains(&(*slot as Slot)) || self.worth(item, hold)).map(|(slot, _)| slot as Slot).collect();
        let mut held = self.relaid() - chosen.iter().map(|slot| u64::from(self.items[*slot as usize].frees())).sum::<u64>();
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

    /// What a re-lay lowering exactly `lowered` (in view order; none is a re-lay as it stands), each to the size it
    /// names, holds and re-prefills: every sent item from the first lowered one, or from the first block a re-lay
    /// cannot lay down as it stood, at the size it then has.
    pub fn priced_at(&self, lowered: &[Lowered]) -> Collapsing {
        let changed = lowered.first().map_or(self.relaid_from, |first| first.slot.min(self.relaid_from)); // map_or: lowering nothing, the re-lay changes her view from where it stops matching
        let from = self.resume.from(changed);
        let mut holds = 0u64;
        let mut rereads = Some(0.0);
        let mut reprefills = 0u64;
        for (slot, item) in self.items.iter().enumerate() {
            let to = lowered.iter().find(|lowered| lowered.slot as usize == slot).map(|lowered| lowered.tokens);
            let laid = to.unwrap_or(item.tokens); // unwrap_or: an item not lowered is laid down as it stands
            holds += u64::from(laid);
            if to.is_some() {
                // An unmeasured re-read chance leaves the re-reads unknown, never zero.
                rereads = rereads.zip(item.hazard).map(|(sum, hazard)| sum + hazard * f64::from(item.tokens));
            }
            if slot >= from as usize && item.standing == Standing::Sent {
                reprefills += u64::from(laid);
            }
        }
        Collapsing { frees: self.now.saturating_sub(holds), holds, reprefills, rereads }
    }

    /// Her view as a re-lay lowering exactly `lowered` stands, before it is sent: each at the size it names, able to
    /// go on to `further`'s next size below it (nothing further to free where it has none). The re-lay lays down again
    /// everything from where it takes her context up, so those items arrive: lowering one of them further re-prefills
    /// nothing more, and lowering one before them re-prefills only what lies between.
    fn lowered(&self, lowered: &[Lowered], further: &dyn Fn(Slot, u8) -> Option<u32>) -> Situation {
        let changed = lowered.first().map_or(self.relaid_from, |first| first.slot.min(self.relaid_from)); // map_or: lowering nothing, the re-lay changes her view from where it stops matching
        let reach = self.resume.from(changed);
        let items: Vec<Held> = self
            .items
            .iter()
            .enumerate()
            .map(|(slot, item)| {
                let standing = if slot >= reach as usize { Standing::Arriving } else { item.standing };
                match lowered.iter().find(|lowered| lowered.slot as usize == slot) {
                    Some(at) => Held { tokens: at.tokens, collapsed: further(at.slot, at.rungs).map_or(at.tokens, |next| next.min(at.tokens)), standing, ..*item }, // map_or: at its last level it stays as it is
                    None => Held { standing, ..*item },
                }
            })
            .collect();
        let now = items.iter().map(|item| u64::from(item.tokens)).sum();
        Situation { items, now, relaid_from: reach, ..self.clone() }
    }

    /// What `Collapse { from }` is worth now, in prefill tokens: what it would save her each act, over the acts she has
    /// held her view as it was last laid down ([`Self::acts`]), less its one re-prefill; `None` unpriced or unmeasured.
    /// At zero, holding what it frees can have cost her exactly what collapsing it does. Negative when the re-lay
    /// holds more than she does.
    pub fn saving(&self, from: Slot) -> Option<f64> {
        self.saves(self.hold_after(from)?, self.priced(from))
    }

    /// The same for a re-lay lowering nothing ([`Action::Relay`]).
    pub fn relay_saving(&self) -> Option<f64> {
        self.saves(self.hold?.at(self.relaid())?, self.priced_at(&[]))
    }

    fn saves(&self, hold: f64, c: Collapsing) -> Option<f64> {
        Some((hold * (self.now as f64 - c.holds as f64) - c.rereads?) * self.acts as f64 - c.reprefills as f64)
    }
}

/// What one collapse frees and costs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Collapsing {
    /// What she holds now less what the re-lay holds; zero when the re-lay holds more (`holds` says how much).
    pub frees: u64,
    /// What her view holds after the re-lay.
    pub holds: u64,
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
    /// Lay her view down again lowering nothing: what nothing offers any more and every superseded version go, at
    /// one re-prefill from where the re-lay stops matching. Offered only when that holds less than she holds now.
    Relay,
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
    /// working copy ([`Situation::lowered`]: the re-lay as it stands), decide again on that, until it keeps. A cut
    /// makes her context smaller, a smaller context prices holding higher, and the next decision can then cut items
    /// the first left whole, before the first cut as well as after it (Codex's cases, 2026-12-19), or take an item it
    /// already lowered down to its NEXT level (Aris, the M5, 2026-12-19: 305 items lowered at 16:47:50Z, 321 again on
    /// her next act at 16:53:57Z; an item priced only at the level below the one it holds has another below that).
    /// Every one of those is made now, at one re-prefill: what the re-lay lays down again goes as low as it is worth
    /// at no further cost, and a cut before it is priced at the re-prefill it adds. `further(slot, n)` is what the
    /// item costs `n` levels below the one its `collapsed` names, `None` past its last. Each pass makes at least one
    /// item strictly smaller, so it ends.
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
        let mut relay = false;
        loop {
            let taken = match Self::priced(&view) {
                Action::Keep => break,
                // What a re-lay drops is dropped; what that leaves is decided again, in the same re-lay.
                Action::Relay => {
                    relay = true;
                    view = situation.lowered(&lowered, further);
                    continue;
                }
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
            (false, None) if relay => Settled { action: Action::Relay, cost, lowered },
            (false, None) => Settled { action: Action::Keep, cost: Collapsing { frees: 0, holds: situation.now, reprefills: 0, rereads: Some(0.0) }, lowered },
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
    /// `Keep`, `Relay`, `Collapse` from the first slot it lowers, or `Fit`.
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
        let relaid = situation.relaid();
        let over = situation.over();
        if !over {
            admissible.push(Action::Keep);
        }
        // Before any cut: what a re-lay drops by itself may be all she needs (Codex on e89e28ae49).
        if relaid < situation.now && (!over || relaid <= u64::from(situation.allowed)) {
            admissible.push(Action::Relay);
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
            if !over || situation.priced(from).holds <= u64::from(situation.allowed) {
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

/// The priced policy: the admissible cut worth the most past its re-prefill ([`Situation::saving`]); `Keep` while
/// holding can not yet have paid for any. Unpriced or unmeasured, `Keep` where admissible, else the first offered: a
/// re-lay that fits, then the first cut, oldest first (goal 7).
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
            Action::Relay => situation.relay_saving(),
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
    /// reading, the acts after it, her newest. Held at 0.066 prefill tokens a held token an act, 25 acts into her epoch.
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
            now: 459_000,
            hold,
            acts: 25,
            allowed: 1_000_000,
            relaid_from: 5,
            resume: Resume::Anywhere,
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
        let forced = |items: Vec<Held>, allowed, acts, per_token_s| Situation {
            now: items.iter().map(|item: &Held| u64::from(item.tokens)).sum(),
            items,
            hold: Some(Holding { per_token_s, prefill_intercept_s: 0.0, prefill_slope_s: 1.0 }),
            acts,
            allowed,
            relaid_from: 4,
            resume: Resume::Anywhere,
        };
        let first = forced(vec![held(11, 2, 0.4), held(24, 2, 0.4), held(28, 6, 0.2), held(29, 2, 0.6)], 53, 2, 19.0);
        assert_eq!(choose(&left(&first)), Action::Keep, "a forced cut never unlocks an earlier one on the next act");
        let second = forced(vec![held(11, 6, 0.3), held(13, 2, 0.4), held(19, 6, 0.6), held(14, 1, 0.7)], 52, 7, 27.0);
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
        let tight = Situation { now: 100, items: vec![Held { tokens: 100, collapsed: 60, hazard: Some(0.0), guard: Guard::Open, standing: Standing::Sent }], hold: Some(Holding { per_token_s: 19.0, prefill_intercept_s: 0.0, prefill_slope_s: 1.0 }), acts: 2, allowed: 30, relaid_from: 1, resume: Resume::Anywhere };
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
        situation.now = situation.relaid();
        assert_eq!(situation.priced(2).reprefills, 0);
        assert_eq!(choose(&situation), Action::Collapse { from: 2 });
    }

    // what this catches: a decision pricing her view as she holds it when a re-lay lays down something else. Two ways,
    // one cause. What a re-lay drops by itself (a superseded version) was charged as held, so a cut lowered her oldest
    // item for room the re-lay already gave back (Codex's fixture on e89e28ae49). And what a re-lay lays down larger
    // (a repeat or a paged read becomes its whole) was priced at the little she held, so a collapse predicted to free
    // 90,094 tokens grew her view by 36,640 (Aiko, the M5, 2026-12-19 19:52:17Z).
    #[test]
    fn a_decision_is_priced_on_what_a_re_lay_lays_down() {
        let open = |tokens, collapsed| Held { tokens, collapsed, hazard: None, guard: Guard::Open, standing: Standing::Sent };
        let newest = Held { tokens: 1_000, collapsed: 1_000, hazard: None, guard: Guard::Protected, standing: Standing::Sent };
        // She holds 42k: 1k, a superseded 20k, its latest 20k, her newest 1k. A re-lay lays down 22k of it.
        let dropped = |allowed| Situation { items: vec![open(1_000, 30), open(20_000, 31), newest], now: 42_000, hold: None, acts: 25, allowed, relaid_from: 1, resume: Resume::Anywhere };
        let settled = Start::settled(&dropped(30_000), &|_, _| None);
        assert_eq!((settled.action, settled.lowered.len(), settled.cost.holds, settled.cost.frees), (Action::Relay, 0, 22_000, 20_000), "the re-lay alone fits her: nothing is lowered");
        assert_eq!(settled.cost.reprefills, 21_000, "everything after the block that went is read again");
        let settled = Start::settled(&dropped(10_000), &|_, _| None);
        assert_eq!((settled.action, settled.cost.holds), (Action::Collapse { from: 0 }, 1_061), "past that, unpriced, oldest first");
        // She holds 10k and fits: a 1k item, a paged read held at 2k whose whole is 9k, her newest 1k. A re-lay holds
        // 11k. Priced so that lowering the read to its 100-token pointer would pay on the 9k, it does not on the 2k
        // she holds: the re-lay would cost her 10k of prefill to free 1.9k.
        let grown = Situation {
            items: vec![open(1_000, 1_000), Held { hazard: Some(0.0), ..open(9_000, 100) }, newest],
            now: 4_000,
            hold: Some(Holding { per_token_s: 0.02, prefill_intercept_s: 1.0, prefill_slope_s: 0.0 }),
            acts: 25,
            allowed: 1_000_000,
            relaid_from: 1,
            resume: Resume::Anywhere,
        };
        assert!(grown.relay_saving().is_some_and(|saving| saving < -13_000.0), "growth is a cost, never hidden: {:?}", grown.relay_saving());
        assert_eq!(Start::settled(&grown, &|_, _| None).action, Action::Keep, "what she holds fits and nothing pays: her work is left alone");
    }

    // what this catches: a cut near her end priced as re-reading only what follows it, when a hybrid mind's context is
    // taken up only from a checkpoint (the receipt on `Resume::Checkpoints`): priced at 310 tokens it paid on most
    // acts; priced from the checkpoint she is rewound to, it does not.
    #[test]
    fn a_cut_is_priced_from_the_checkpoint_she_is_rewound_to() {
        let mut situation = aiko(Some(0.066));
        situation.items[4].standing = Standing::Sent;
        assert_eq!(situation.priced(3).reprefills, 200 + 3_000, "cut anywhere: the lowered item and what follows it");
        situation.resume = Resume::Checkpoints(vec![1, 5]);
        assert_eq!(situation.priced(3).reprefills, 30_000 + 400_000 + 200 + 3_000, "rewound to the checkpoint before slot 1");
        situation.resume = Resume::Checkpoints(vec![4, 5]);
        assert_eq!(situation.priced(3).reprefills, 20_000 + 30_000 + 400_000 + 200 + 3_000, "no checkpoint at or before the cut: from her head");
        // What her view ends at is a checkpoint: lowering only this act's arrivals re-prefills nothing.
        let mut arriving = aiko(Some(0.066));
        arriving.resume = Resume::Checkpoints(vec![4]);
        assert_eq!(arriving.priced_at(&[Lowered { slot: 4, rungs: 1, tokens: 100 }]).reprefills, 0);
        // The re-lay as it stands lays down again everything from the checkpoint it rewinds her to: lowering more
        // there re-prefills nothing more, and what stands before it is still held.
        situation.resume = Resume::Checkpoints(vec![1, 5]);
        let left = situation.lowered(&[Lowered { slot: 2, rungs: 1, tokens: 300 }], &|_, _| None);
        assert_eq!((left.relaid_from, left.items[0].standing, left.items[1].standing), (1, Standing::Sent, Standing::Arriving));
        assert_eq!(left.priced(3).reprefills, 0, "the 6k after it goes down in the same re-lay for nothing");
    }

    // what this catches: a re-lay taken on a predicted life (the M5, 2026-12-24: her last closed epoch's length, one
    // sample). Aiko, 22:45:45Z: 2,384 acts, so re-prefilling 65,822 tokens to free 24,670 at 0.0243 a held token an act
    // read as paying, 38 minutes after her last collapse. Aris, 21:50:53Z: 447 acts, 15,623 to free 3,602 at 0.0103, 9
    // minutes after hers. At 22:53:45Z, one act after a collapse, 7,207 to free 14,398 at 0.0156. Priced over the acts
    // she has held her view since it was laid down, each keeps until holding can have paid for it: 110 acts, 422, 33.
    // One that pays at once is still taken at once: 341,880 freed for 61,502 at 0.0417 (Aiko, 22:07:23Z).
    #[test]
    fn a_re_lay_waits_until_holding_can_have_paid_for_it() {
        // Her head, what the cut frees (cold, down to a 100-token stub), and what follows it whole.
        let view = |frees: u32, reprefills: u32, hold: f64, acts: u64| {
            let fixed = |tokens| Held { tokens, collapsed: tokens, hazard: None, guard: Guard::Protected, standing: Standing::Sent };
            let cold = Held { tokens: frees + 100, collapsed: 100, hazard: Some(0.0), guard: Guard::Open, standing: Standing::Sent };
            let items = vec![fixed(25_000), cold, fixed(reprefills - 100)];
            Situation { now: items.iter().map(|item| u64::from(item.tokens)).sum(), items, hold: Some(flat(hold)), acts, allowed: 1_000_000, relaid_from: 3, resume: Resume::Anywhere }
        };
        let aiko = |acts| view(24_670, 65_822, 0.0243, acts);
        assert_eq!(aiko(1).priced(1).reprefills, 65_822);
        assert_eq!(choose(&aiko(20)), Action::Keep, "twenty acts since her last collapse: 11,990 against 65,822");
        assert_eq!(choose(&aiko(109)), Action::Keep);
        assert_eq!(choose(&aiko(110)), Action::Collapse { from: 1 }, "holding it can have cost what collapsing it does");
        let aris = |acts| view(3_602, 15_623, 0.0103, acts);
        assert_eq!((choose(&aris(421)), choose(&aris(422))), (Action::Keep, Action::Collapse { from: 1 }));
        let after_a_collapse = |acts| view(14_398, 7_207, 0.0156, acts);
        assert_eq!((choose(&after_a_collapse(2)), choose(&after_a_collapse(32)), choose(&after_a_collapse(33))), (Action::Keep, Action::Keep, Action::Collapse { from: 1 }));
        assert_eq!((choose(&view(341_880, 61_502, 0.0417, 4)), choose(&view(341_880, 61_502, 0.0417, 5))), (Action::Keep, Action::Collapse { from: 1 }));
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
