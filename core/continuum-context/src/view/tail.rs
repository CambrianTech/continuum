//! Her act's tail, judged and rendered by the view before it is sent, and joining her view once it
//! is served (CONTINUUM-ENGINE section 5, "Revision, 2026-11-11: her act's tail is a source"). The tail (her call,
//! its result, the ask, the act's framing and working context) is a [`Source`] for its rendering,
//! keys, element identity and repeat judgement, but never a start source: its claims are the act's
//! own in the one allocation (REQUIRED, NEWEST, LAST_MOVE), so a start grants it nothing, and a
//! turnover starts from her view's sources, its tail judged after.
//!
//! Two steps, because an act can be rendered several times before one is served (a capacity
//! refusal's refit, a grant that moved, an engine that cannot count it): [`View::judge_tail`] is
//! pure, so every re-render judges afresh and nothing unsent ever enters her epoch;
//! [`View::append_tail`] appends exactly what the served prompt carried.
//!
//! Every tail item is judged as every arriving item is: a repeat of an act whose whole she holds
//! arrives as its repeat block (invariant 4), and an item whose element her epoch already shows is
//! shown (one element, one occurrence). Its level is the act's: whole, or the page the allocation
//! chose for her newest result (`Level::Page`). Once it is held, her sources' items for the same
//! elements are covered: never shown a second time, and read as she read them in her tail
//! (`View::renders`).

use super::{key, repeat::resolve, Advance, View};
use crate::cause::{Cause, ElementId};
use crate::epoch::{Block, Observed, SourceId};
use crate::level::Level;
use crate::source::{Item, Source};

/// One tail item as the view judged it for this act: where it goes, its level, what it renders.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Judged<T> {
    id: SourceId,
    element: ElementId,
    level: Level,
    /// Who may read it (its item's visibility).
    visibility: crate::perceived::Visibility,
    /// Where its item came from, if its source named it.
    #[serde(default)]
    attribution: Option<Box<crate::attribution::Attribution>>,
    /// What her prompt shows of it.
    pub text: T,
}

impl<T: Block> Judged<T> {
    /// Who may read it: what a capture of a prompt carrying it withholds.
    pub fn visibility(&self) -> crate::perceived::Visibility {
        self.visibility
    }

    /// Her tail with no view to judge it against (none could start, or her view is not placed
    /// yet): every item at `level`, as a view that holds nothing judges it (nothing is held, so
    /// nothing is a repeat or already shown).
    pub fn unheld(tail: &dyn Source<T>, level: impl Fn(&Item<T>) -> Level) -> Vec<Self> {
        tail.items().into_iter().map(|item| {
            let level = level(&item);
            Self::at(tail, item, level)
        }).collect()
    }

    /// `item` of `tail` at `level`: a page is the item's summary (the page the act's allocation cut).
    fn at(tail: &dyn Source<T>, mut item: Item<T>, level: Level) -> Self {
        let id = key(tail.name(), &item.key);
        let element = item.id();
        let visibility = item.visibility;
        let attribution = crate::attribution::named(visibility, item.attribution.take()); // moved: the judged item carries it
        let text = match level {
            Level::Page => item.summary.clone().unwrap_or_else(|| crate::source::whole(tail, item.clone())), // JUSTIFIED: a page the source did not render is her whole result: the newest is never cut by a missing page
            _ => crate::source::whole(tail, item),
        };
        Self { id, element, level, text, visibility, attribution }
    }

    /// The occurrence it shows: which item of her tail it is.
    pub fn element(&self) -> ElementId {
        self.element
    }

    /// The level her view judged it at.
    pub fn level(&self) -> Level {
        self.level
    }
}

impl<T: Block> View<T> {
    /// Judge `tail`'s items that arrive for the first time this epoch, in its order, without
    /// touching her epoch. `history` is the source her earlier acts arrive through (her actions):
    /// its items are what a repeat may point at, never judged here. `level` is each item's level as
    /// the act's allocation decided it (`Level::Page` for a paged result, its page carried as the
    /// item's summary; `Level::Full` otherwise); a repeat overrides it.
    pub fn judge_tail(&self, tail: &dyn Source<T>, history: &dyn Source<T>, level: impl Fn(&Item<T>) -> Level) -> Vec<Judged<T>> {
        let name = tail.name().to_owned();
        let arriving: Vec<Item<T>> = tail.items();
        let arriving_keys: Vec<String> = arriving.iter().map(|item| item.key.clone()).collect();
        let earlier = history.items();
        let earlier_n = earlier.len();
        let mut items = earlier;
        items.extend(arriving);
        // Whole is the element's, whichever source's key it arrived under: an act her tail showed
        // whole is held under the tail's key, never under her actions'.
        let (items, repeats) = resolve(
            tail,
            items,
            |earlier| self.epoch.holds_element_whole(earlier.id()),
            |item| arriving_keys.contains(&item.key) && !self.epoch.holds(&key(&name, &item.key)),
        );
        let arrived: Vec<(Item<T>, Option<ElementId>)> = items.into_iter().zip(repeats).skip(earlier_n).collect();
        // Sent already under its own key: never again. Shown already as another source's element:
        // not again, unless an item it is linked to (one follows the other, as her result follows
        // her call) is sent now: an exchange is one unit, so a call never arrives without its result
        // (Benchy on the M5, 2026-11-25: her view held her newest act at a pointer after a restart, her
        // result was dropped and her call kept, and every act refused the unpaired batch).
        let sent_before: Vec<bool> = arrived.iter().map(|(item, _)| self.epoch.holds(&key(&name, &item.key))).collect();
        let shown: Vec<bool> = arrived.iter().map(|(item, _)| self.epoch.holds_element(item.id())).collect();
        let sent_now = |at: usize| !sent_before[at] && !shown[at];
        let linked = |a: &Item<T>, b: &Item<T>| a.cause() == Cause::Of(b.id()) || b.cause() == Cause::Of(a.id());
        let keep: Vec<bool> = (0..arrived.len())
            .map(|at| !sent_before[at] && (!shown[at] || (0..arrived.len()).any(|other| other != at && sent_now(other) && linked(&arrived[at].0, &arrived[other].0))))
            .collect();
        let mut judged = Vec::new();
        for ((item, repeat_of), keep) in arrived.into_iter().zip(keep) {
            if !keep {
                continue;
            }
            let level = match repeat_of {
                Some(of) => Level::Repeat { of },
                None => level(&item),
            };
            judged.push(Judged::at(tail, item, level));
        }
        judged
    }

    /// Append what the served prompt's tail carried ([`View::judge_tail`]), in order: from here on
    /// it is held, so her next prompt extends this one.
    pub fn append_tail(&mut self, judged: Vec<Judged<T>>) -> Advance {
        self.offered.clear(); // answered, or held now: nothing stays in flight
        self.unanswered = false; // [`View::hold_offered`] says otherwise
        let mut advance = Advance::default();
        for Judged { id, element, level, text, visibility, attribution } in judged {
            if matches!(level, Level::Repeat { .. }) {
                self.repeats.insert(id.clone());
                advance.repeats += 1;
            }
            let chars = text.chars();
            if let Observed::Appended { .. } = self.epoch.observe(crate::epoch::Sighting { source: id, element: Some(element), level, text, visibility, attribution }) {
                advance.items += 1;
                advance.chars += chars;
            }
        }
        // The tail is this act's growth too: the next start reserves room for it.
        match self.appended.last_mut() {
            Some(last) => *last += advance.chars,
            None => self.appended.push(advance.chars),
        }
        advance
    }

    /// The prompt carrying `judged` as its tail is handed to the engine now. A context is a FIFO (CONTINUUM-ENGINE,
    /// "governing law": nothing already sent is ever moved), and the engine prefills what it is handed long before it
    /// answers, so the order is fixed here, not at the answer: an act that ends unanswered (a stop, a restart, a new
    /// stimulus) is followed by one that extends these bytes. Aris on the M5, 2026-12-11: a 213k-token result waited
    /// in her tail behind a 52k-char view; each wake's notices and each board line arrived ahead of it, and every
    /// attempt prefilled it again (prompt 239,207, reused 25,845; four times between 07:04Z and 08:25Z, no turn served).
    pub fn offer_tail(&mut self, judged: Vec<Judged<T>>) {
        self.offered = judged;
        self.unanswered = true;
    }

    /// Whether the prompt this view was sent in still waits for its answer: the engine read it, or is part way through, and
    /// the act that follows goes on with it. What it may hold was decided when it was sent. Deciding again while it waits
    /// gives a prompt that parts from what was read near its start, and on a node whose reading takes longer than its
    /// restarts are apart no act ends at all (Eitan, the Intel Mac, 2026-12-26: 122,000 to 126,000 tokens asked for at
    /// 16:49, 18:41, 21:02 and 22:33Z, each read again from token 12,233 or so with 63,845 of them held).
    pub fn unanswered(&self) -> bool {
        self.unanswered
    }

    /// The engine refused the offered prompt before holding any of it (it does not fit, her grant moved): her next
    /// render judges her tail afresh, as if it had never been offered.
    pub fn withdraw_tail(&mut self) {
        self.offered.clear();
        self.unanswered = false;
    }

    /// Let go of a tail offered and never answered when its engine would read past it sooner by starting it again: her
    /// newest result then comes back sized by what she can read in an act (`crate::allocation`), and the act can end.
    /// Held, it costs what is left of it to read, at least all but one act's worth; offered again it costs at most one
    /// act's worth. So it goes only past twice what she `reads` in an act, and a tail sized by that rule never does,
    /// however her rate drifts. Unmeasured, it stays. Eitan, the Intel Mac, 2026-12-26: a 312,223-char result, sent before
    /// results were sized by her reading, was held as sent at every resume, and no act of theirs ended from 10:22Z on.
    /// What it cost, if it was let go.
    pub fn release_unreadable(&mut self, reads: Option<u32>, estimate: &dyn crate::cost::Estimate<T>) -> Option<usize> {
        let tokens: usize = self.offered.iter().map(|judged| estimate.block(&judged.text)).sum();
        if tokens <= (reads? as usize).saturating_mul(2) {
            return None;
        }
        self.withdraw_tail();
        Some(tokens)
    }

    /// Hold the tail offered and never answered, at the start of her next act: appended as it was offered, and
    /// nothing may rewind past it ([`View::readmit`] answers `None`), because the engine may hold every token of
    /// it. `None` when nothing is in flight.
    pub fn hold_offered(&mut self) -> Option<Advance> {
        if self.offered.is_empty() {
            return None;
        }
        let offered = std::mem::take(&mut self.offered);
        let advance = self.append_tail(offered);
        self.sent_events = self.epoch.events().len();
        self.act = None;
        self.unanswered = true;
        Some(advance)
    }
}
