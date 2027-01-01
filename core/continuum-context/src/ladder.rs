//! The one contract every budget consumer answers (Joel, 2026-11-07: "The rag budgeting should
//! collapse rather than crap out"; "It should know how each budgeted item reduces or collapses").
//!
//! A consumer (her tools, the tool menu in her framing, a grounding source, her newest result, the
//! required input) is a list of ITEMS, each with its own LEVELS: most detail first, each smaller
//! than the one above, and the last its HARD LIMIT (its pointer, an expand handle; or, for input
//! she must read whole, the whole itself). Every cost is measured from the rendered item by its
//! producer, in the allocation's unit; nothing here is a size.
//!
//! [`Leveled::reduce`] answers "what is the most you can show within this target": the same rule
//! the view's start applies to its sources' items (`view::allot`), newest (most important) item
//! first, each at the most detail that still fits, and an older item never more whole than a newer
//! one, so shrinking is oldest (least important) first and never her newest.
//! [`Leveled::options`] lists every distinct answer, most detail first: the ladder the act's search
//! chooses among ([`crate::allocation::search`]).

use crate::level::Level;

/// One item's levels in the allocation's unit, most detail first, each strictly smaller than the
/// one above, each tagged with what it is as the view names levels. The last is the item's hard
/// limit: never shown smaller than it. How an item shrinks is its provider's to say: a
/// [`crate::source::Source`] answers it per item ([`crate::source::Source::ladder`]), every other
/// consumer builds its own; everything that lowers an item reads it here, never re-derives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rungs {
    costs: Vec<u32>,
    levels: Vec<Level>,
}

impl Rungs {
    /// An item's levels as its producer measured them, most detail first, named by position: its
    /// first whole, its last its pointer, any between a summary. A level no smaller than the one kept
    /// above it saves nothing and is not a level (`levels::is_a_level`, the one rule): it is skipped.
    /// `None` for an item with no level at all.
    pub fn new(costs: impl IntoIterator<Item = u32>) -> Option<Self> {
        let mut costs = costs.into_iter();
        let whole = costs.next()?;
        Some(Self::kept(whole, (), costs.map(|cost| (cost, ()))).0)
    }

    /// An item's levels from its whole down, each with what it is to its producer (`tag`), aligned:
    /// the tags returned are exactly one per rung, in rung order, and the rungs are named by position
    /// ([`Self::new`]). A level no smaller than the one kept above it is not a level and leaves with
    /// its tag. It cannot fail: the whole is always a level, so a producer never needs a fallback for
    /// "no levels" (a fallback could only price a real item at a level it does not have).
    pub fn kept<T>(whole: u32, whole_tag: T, smaller: impl IntoIterator<Item = (u32, T)>) -> (Self, Vec<T>) {
        let (costs, tags) = Self::smaller_only(whole, whole_tag, smaller);
        let last = costs.len() - 1;
        let levels = (0..costs.len()).map(|rung| if rung == 0 { Level::Full } else if rung == last { Level::Pointer } else { Level::Summary }).collect();
        (Self { costs, levels }, tags)
    }

    /// An item's levels from its whole down, each tagged with the level it is: what a source whose
    /// item shrinks in its own way says (a summary that costs less than its pointer ends at its
    /// summary). In any unit; each cost is clamped to a rung's ([`rung`]).
    pub fn tagged(whole: usize, smaller: impl IntoIterator<Item = (usize, Level)>) -> Self {
        let (costs, levels) = Self::smaller_only(rung(whole), Level::Full, smaller.into_iter().map(|(cost, level)| (rung(cost), level)));
        Self { costs, levels }
    }

    fn smaller_only<T>(whole: u32, whole_tag: T, smaller: impl IntoIterator<Item = (u32, T)>) -> (Vec<u32>, Vec<T>) {
        let mut costs = vec![whole];
        let mut tags = vec![whole_tag];
        for (cost, tag) in smaller {
            if costs.last().is_some_and(|&above| cost < above) {
                costs.push(cost);
                tags.push(tag);
            }
        }
        (costs, tags)
    }

    /// An item with one level: shown whole or not at all, and never smaller (input she must read).
    pub fn whole(cost: u32) -> Self {
        Self { costs: vec![cost], levels: vec![Level::Full] }
    }

    pub fn costs(&self) -> &[u32] {
        &self.costs
    }

    pub fn full(&self) -> u32 {
        self.costs[0]
    }

    /// Its hard limit: its last level.
    pub fn limit(&self) -> u32 {
        self.costs[self.costs.len() - 1]
    }

    /// What its level `rung` is.
    pub fn class(&self, rung: usize) -> Level {
        self.levels[rung]
    }

    /// Its levels from `ceiling` down: what an item held under a ceiling may still show. Unchanged when it has no
    /// level that low (it never shrinks that far).
    pub fn under(mut self, ceiling: Level) -> Self {
        if let Some(first) = self.levels.iter().position(|level| level.detail() <= ceiling.detail()) {
            self.costs.drain(..first);
            self.levels.drain(..first);
        }
        self
    }

    /// Only its level at `ceiling` (its most detailed no higher): an item with one level is its own floor and caps
    /// nothing older ([`Leveled::reduce_over`]). Unchanged when it has no level that low.
    pub fn held_at(self, ceiling: Level) -> Self {
        match self.levels.iter().position(|level| level.detail() <= ceiling.detail()) {
            Some(at) => Self { costs: vec![self.costs[at]], levels: vec![self.levels[at]] },
            None => self,
        }
    }

    /// Whether it has a level between its whole and its last: an item without one is its own summary.
    fn summarizes(&self) -> bool {
        self.levels.iter().any(|level| matches!(level, Level::Summary | Level::Page))
    }

    /// The next level with less detail than `held` and what it costs there; `None` when `held` is its last.
    pub fn below(&self, held: Level) -> Option<(Level, u32)> {
        self.levels.iter().zip(&self.costs).find(|(level, _)| level.detail() < held.detail()).map(|(level, cost)| (*level, *cost))
    }
}

/// A cost in a rung's unit: past 4G tokens, the most a rung says.
pub fn rung(tokens: usize) -> u32 {
    u32::try_from(tokens).unwrap_or(u32::MAX) // unwrap_or: a block past 4G tokens is priced at the most a rung says
}

/// What a consumer IS to her, which decides the least a CHOICE may show of it above its hard limit
/// (the time price of context, `allocation::priced`). Its hard limit itself never moves: a window
/// too small for more still shows any consumer at its hard limit, the one path to a pointer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Consumer {
    /// What she reads (her conversation, her grounding, results): a choice may show it at its
    /// hard limit.
    #[default]
    Context,
    /// What she acts through (her tools, her held card): a choice never shows an item below its
    /// summary. A verb at its bare name costs her a `help` call and an extra act to use, which no
    /// value the allocation weighs can see (the dyno on #5822: the price took her tool schemas
    /// from 8.5-10.4k tokens to 245-717, names only).
    Actionable,
}

impl Consumer {
    /// `leveled` as a choice may show it: unchanged for context; for an actionable consumer each
    /// item without its pointer (an item with a summary keeps down to it, one whole and pointer
    /// only stays whole).
    pub fn choosable(self, leveled: &Leveled) -> Leveled {
        match self {
            Consumer::Context => leveled.clone(),
            Consumer::Actionable => Leveled::new(leveled.items.iter().map(Rungs::above_pointer).collect()),
        }
    }
}

impl Rungs {
    /// Its levels without its pointer: down to its summary, or whole when it has none.
    fn above_pointer(&self) -> Rungs {
        let keep = self.costs.len().saturating_sub(1).max(1);
        Rungs { costs: self.costs[..keep].to_vec(), levels: self.levels[..keep].to_vec() }
    }
}

/// A consumer: its items, least important first (the oldest, or the least used), so the most
/// important item is the last and keeps detail longest.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Leveled {
    items: Vec<Rungs>,
}

/// What a consumer shows under one target: each item's level (an index into its [`Rungs`]) and
/// what they cost together.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Choice {
    pub rungs: Vec<usize>,
    pub cost: u32,
}

/// What [`Leveled::reduce_over`] raised: each item's level, and how many of the oldest it left at their floor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Raised {
    pub rungs: Vec<usize>,
    pub run: usize,
}

impl Leveled {
    pub fn new(items: Vec<Rungs>) -> Self {
        Self { items }
    }

    /// One item: required input, her last move.
    pub fn one(item: Rungs) -> Self {
        Self { items: vec![item] }
    }

    pub fn items(&self) -> &[Rungs] {
        &self.items
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Every item whole: what it wants.
    pub fn want(&self) -> u32 {
        self.items.iter().map(Rungs::full).fold(0, u32::saturating_add)
    }

    /// Every item at its hard limit: the least it can be. Derived, never declared: a consumer
    /// cannot claim a floor its items do not have.
    pub fn hard_limit(&self) -> u32 {
        self.items.iter().map(Rungs::limit).fold(0, u32::saturating_add)
    }

    /// The cost of `rungs` (one level per item).
    pub fn cost_of(&self, rungs: &[usize]) -> u32 {
        self.items.iter().zip(rungs).map(|(item, &rung)| item.costs()[rung]).fold(0, u32::saturating_add)
    }

    /// The most it can show within `target`: every item starts at its hard limit; what the target
    /// leaves above them is spent most important item first ([`Self::reduce_over`], the floor of the
    /// oldest items the sum of their limits). A target below the hard limit answers the hard limit:
    /// the caller compares.
    pub fn reduce(&self, target: u32) -> Choice {
        let mut limits = Vec::with_capacity(self.items.len() + 1);
        limits.push(0u32);
        for item in &self.items {
            limits.push(limits[limits.len() - 1].saturating_add(item.limit()));
        }
        let raised = self.reduce_over(target, |count| limits[count]);
        let rungs = raised.rungs;
        Choice { cost: self.cost_of(&rungs), rungs }
    }

    /// The most it can show within `target` above `floor(count)`, what its oldest `count` items cost
    /// together at their floor (the sum of their limits, or less where a view's source folds its
    /// oldest run into one block, `view::allot`): spent most important item first, each taking the
    /// most detail that fits beside the floor of the items older than it, never a level of more detail
    /// than the item after it holds (whole above summary above pointer, `Rungs::class`). An item with
    /// one level is its own floor and holds no ceiling. Where even an item's limit does not fit
    /// beside the floor below it, it and every older item stay at their floor ([`Raised::run`]). The
    /// one walk every consumer's levels are chosen by: the act's allocation and a view's start.
    pub fn reduce_over(&self, target: u32, floor: impl Fn(usize) -> u32) -> Raised {
        let mut rungs: Vec<usize> = self.items.iter().map(|item| item.costs().len() - 1).collect();
        let mut paid = floor(self.items.len());
        let mut spare = target.saturating_sub(paid);
        let mut ceiling = Level::Full.detail();
        let mut run = self.items.len();
        while run > 0 {
            let item = &self.items[run - 1];
            let below = floor(run - 1);
            let budget = spare.saturating_add(paid);
            if item.costs().len() == 1 {
                spare = budget.saturating_sub(below.saturating_add(item.limit()));
                paid = below;
                run -= 1;
                continue;
            }
            // An item with no level between its whole and its pointer is its own summary: under a
            // summary ceiling it stays whole when it fits, and the ceiling holds (Cormac on #5426: a
            // short result older than one big read fell to its pointer and collapsed every older
            // item with it).
            let own_summary = !item.summarizes();
            let allowed = |rung: usize| {
                let rank_of = item.class(rung).detail();
                rank_of <= ceiling || (rung == 0 && own_summary && ceiling == Level::Summary.detail())
            };
            let Some((rung, &cost)) = item.costs().iter().enumerate().find(|&(rung, &cost)| allowed(rung) && cost.saturating_add(below) <= budget) else {
                break;
            };
            rungs[run - 1] = rung;
            spare = budget - below - cost;
            paid = below;
            if !(rung == 0 && own_summary && ceiling == Level::Summary.detail()) {
                ceiling = item.class(rung).detail();
            }
            run -= 1;
        }
        Raised { rungs, run }
    }

    /// Every distinct answer [`Self::reduce`] gives, most detail first, from every item whole to
    /// every item at its hard limit: the ladder the act's search chooses among. Each is the most it
    /// can show within the next smaller cost, so no answer is dominated by another of equal cost.
    pub fn options(&self) -> Vec<Choice> {
        let mut options = vec![self.reduce(self.want())];
        let limit = self.hard_limit();
        while let Some(last) = options.last() {
            if last.cost <= limit {
                break;
            }
            let next = self.reduce(last.cost - 1);
            if next.cost >= last.cost {
                break;
            }
            options.push(next);
        }
        options
    }

    /// The answer at its hard limit.
    pub fn at_limit(&self) -> Choice {
        let rungs: Vec<usize> = self.items.iter().map(|item| item.costs().len() - 1).collect();
        Choice { cost: self.cost_of(&rungs), rungs }
    }
}

#[cfg(test)]
mod tests;
