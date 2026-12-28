//! Which level each item of one source renders at under a start's grant, and what its floor is.
//!
//! The floor of a source is what its items cost at their least: one fold block for the whole
//! run when the source folds them ([`Source::fold`]) and the block costs less than their
//! pointers, else each item's pointer. A floor that is a sum of pointers grows with every act
//! she ever takes (Aris on the M5, 2026-10-29 22:00Z: 97 results in her view, 2 whole, ~95
//! pointers at ~190 chars each, ~4.5k tokens before anything whole fit); one block does not.

use crate::epoch::Block;
use crate::cost::Estimate;
use crate::source::{Item, Source};

pub(super) use crate::level::Level;

/// What a start gives one source: each item's level, and the fold block that renders the
/// items at [`Level::Folded`] (the contiguous oldest run), `Some` exactly when one is folded.
pub(super) struct Allotment<T> {
    pub levels: Vec<Level>,
    pub fold: Option<T>,
}

/// The fold block standing for the oldest run `run` when its source folds it and the block
/// costs less than the run's pointers (`pointers`), else `None`: the run floors at its pointers.
/// Decided in the caller's cost, the one the view allots by, so the view and the caller's claim
/// ([`floor`]) price the same rendering. `Source::fold` reads only the run's ends, so asking it
/// once per item a start raises is O(1) each.
fn fold_of<T: Block>(
    source: &(impl Source<T> + ?Sized),
    run: &[Item<T>],
    pointers: usize,
    cost: &dyn Estimate<T>,
) -> Option<T> {
    if run.is_empty() {
        return None;
    }
    source
        .fold(run)
        .filter(|block| cost.block(block) < pointers)
}

/// How many of `items`' leading items stand as themselves: an item with no summary, nothing
/// stored and a pointer as long as its whole has nothing to give up, so folding it saves nothing
/// and only moves the front of her view (her `[actions]` banner folded into the block broke the
/// prefix a turnover keeps, `consecutive_acts_share_the_whole_view_and_a_turnover_keeps_the_settled_front`).
/// They render as themselves at the floor; the fold run is the oldest items after them.
fn standing_head<T: Block>(items: &[Item<T>]) -> usize {
    items
        .iter()
        .take_while(|item| {
            item.summary.is_none()
                && item.stored.is_none()
                && item
                    .pointer
                    .as_ref()
                    .is_some_and(|pointer| pointer.chars() == item.full.chars())
        })
        .count()
}

/// Each of `items` at the level `level_of` pins (a re-lay, `view/cache.rs`): what her view holds, with the items her
/// cache decision lowered. The pinned-folded run is re-rendered as its source's one fold block; a run its source no
/// longer folds stands at its pointers.
pub(super) fn pinned<T: Block>(source: &(impl Source<T> + ?Sized), items: &[Item<T>], level_of: impl Fn(&Item<T>) -> Level) -> Allotment<T> {
    let mut levels: Vec<Level> = items.iter().map(level_of).collect();
    let folded = levels.iter().position(|level| *level == Level::Folded).zip(levels.iter().rposition(|level| *level == Level::Folded));
    let fold = folded.and_then(|(first, last)| source.fold(&items[first..=last]));
    if fold.is_none() {
        levels.iter_mut().filter(|level| **level == Level::Folded).for_each(|level| *level = Level::Pointer);
    }
    Allotment { levels, fold }
}

/// What `items` of `source` cost at their floor, priced by the caller's `cost`: the one owner of a
/// source's floor, for the view's own claim and any caller pricing it for its allocation.
/// Whether the floor is the fold block or the pointers is [`fold_of`]'s decision, the view's.
pub fn floor<T: Block>(cost: &dyn Estimate<T>, source: &(impl Source<T> + ?Sized), items: &[Item<T>]) -> usize {
    let head = standing_head(items);
    let pointers = |run: &[Item<T>]| -> usize { run.iter().map(|item| item.pointer_cost(cost)).sum() };
    let (standing, rest) = items.split_at(head);
    let rest_pointers = pointers(rest);
    pointers(standing)
        + match fold_of(source, rest, rest_pointers, cost) {
            Some(block) => cost.block(&block),
            None => rest_pointers,
        }
}

/// What a start allots one source by: its grant, the cost its grants are made in, and the ceiling her cache decision
/// left on an item (`view/lowered.rs`).
pub(super) struct Terms<'a, T, C> {
    pub grant: usize,
    pub cost: &'a dyn Estimate<T>,
    pub ceiling_of: C,
}

/// The level a `grant` gives each item, every level priced by the caller's `cost` (the allocation estimate its
/// grants are made in, never an average converting them). Every item starts at the floor (folded
/// with the rest when its source folds, else its pointer); what the grant leaves above it is
/// spent newest first, each item taking the most detail that still fits, and never more detail
/// than the item after it: shrinking is oldest first (goal 7), so an older item is never kept
/// more whole than a newer one, and the folded items are always the contiguous oldest run.
///
/// Her work in hand comes first (`Item::in_hand`: the read of the file she is editing, the note
/// she wrote on what her last change did): each such item keeps its whole while the grant holds it
/// beside every other item at its floor, the oldest of them given up first when it cannot. It is
/// charged to this grant like any item and stands whole where it is, the oldest run folding around
/// it, so what she is working on never leaves her view at a turnover (Aris on the M5, 2026-11-14 00:24-00:28Z: two turnovers
/// collapsed the 849-line file she was editing to its outline and she read it whole again after
/// each). It caps nothing older and is capped by nothing newer: the rest of the source keeps the
/// rule below.
///
/// The arithmetic: `floor(k)` is what the oldest `k` items cost at their floor. With item `i`
/// still in the run, what it and every older item may cost is `spare + floor(i + 1)`; raising
/// it to a level of `size` leaves the older run at `floor(i)`, so it is affordable when
/// `size + floor(i) <= spare + floor(i + 1)`, and leaves that difference as the new spare.
/// Without a fold `floor(i + 1) - floor(i)` is the item's own pointer, the arithmetic before
/// folding; with one, the run's block is repriced as it shrinks and refunded whole when the
/// last folded item rises. An item her work holds floors at its whole, so the walk passes it
/// keeping what the older run may still spend. The first item that cannot afford even its pointer stops the walk:
/// it and everything older stay at their floor.
///
/// One item too large to keep whole takes its summary instead of collapsing every older item
/// to a line with it (a 51,827-char file read that ended the run left Aiko nothing of it, so
/// she read it whole 9 times in 43 acts, the M5, 2026-10-25). It still caps the older ones:
/// filling them past it doubled the size of every start (median 14,238 -> 27,696 chars) and
/// the median act went 83-111 s -> 140 s under the same eleven residents (canary 28bf81fa7 vs
/// 3cd34f87c, the M5, 2026-10-25 17:00-18:06Z).
///
/// An item her cache decision lowered (`ceiling_of`, `view/lowered.rs`) is priced at that level and stays there: one
/// level, so it is charged what she holds, rises with no grant, and caps nothing older. Charged whole and lowered
/// afterwards, it spent the grant it no longer used and pushed OLDER whole items down in place (Cormac on #6673:
/// a 1,000, b 50,000 lowered to its pointer, c 1,000, d 1,000; any grant from 4,000 to 51,500 collapsed a). Only a
/// grant that cannot hold her view that way lets such an item fall further.
pub(super) fn allot<T: Block, C: Fn(&Item<T>) -> Option<Level>>(source: &(impl Source<T> + ?Sized), items: &[Item<T>], terms: Terms<'_, T, C>) -> Allotment<T> {
    let Terms { grant, cost, ceiling_of } = terms;
    // Her work in hand that no decision lowered: a lowered item stays lowered until she reopens it.
    let open: Vec<usize> = items.iter().enumerate().filter(|(_, item)| item.in_hand && ceiling_of(item).is_none()).map(|(index, _)| index).collect();
    // How each item shrinks is its source's to say (`Source::ladder`), from her decision's ceiling down; `held`
    // keeps a lowered item at exactly that ceiling.
    let ladders = |held: bool| -> Vec<crate::ladder::Rungs> {
        let ladder_of = |item| match (ceiling_of(item), source.ladder(item, cost)) {
            (Some(ceiling), ladder) if held => ladder.held_at(ceiling),
            (Some(ceiling), ladder) => ladder.under(ceiling),
            (None, ladder) => ladder,
        };
        items.iter().map(ladder_of).collect()
    };
    let laddered = Laddered { source, items, ladders: ladders(true), cost };
    // Her work in hand, newest kept longest: the most of it whose floor the grant holds, its oldest
    // given up first; none of it when even her newest alone does not fit.
    let fits = (0..open.len()).map(|drop| Floors::new(&laddered, &open[drop..])).find(|floors| floors.at(items.len()).0 <= grant);
    if let Some(floors) = fits {
        return walk(&floors, &laddered.ladders, grant);
    }
    let floors = Floors::new(&laddered, &[]);
    if floors.at(items.len()).0 <= grant {
        return walk(&floors, &laddered.ladders, grant);
    }
    // The grant cannot hold her view with every lowered item where her decision left it: they may fall further.
    let squeezed = Laddered { ladders: ladders(false), ..laddered };
    walk(&Floors::new(&squeezed, &[]), &squeezed.ladders, grant)
}

/// A source's items, each with how it shrinks (`Source::ladder`), priced in the caller's cost.
struct Laddered<'a, T: Block, S: Source<T> + ?Sized> {
    source: &'a S,
    items: &'a [Item<T>],
    ladders: Vec<crate::ladder::Rungs>,
    cost: &'a dyn Estimate<T>,
}

/// What each prefix of a source's items costs at the floor while the items at `held` (ascending
/// indices) stay whole.
///
/// A held item inside the oldest run stands whole where it is; the run's other items still fold
/// into its one block, which names only items it holds at its ends (a held item at an end is left
/// out of the slice its source folds), so holding one read never costs the floor of every act
/// after it.
struct Floors<'a, T: Block, S: Source<T> + ?Sized> {
    of: &'a Laddered<'a, T, S>,
    held: &'a [usize],
    /// Sums the pointers of the items the run may fold.
    pointers: Vec<usize>,
    /// Sums the wholes of the held items.
    kept: Vec<usize>,
    /// For each prefix, the end of its last foldable item: a held item is never a run's end.
    ends: Vec<usize>,
    /// The run's first foldable item: the first past the leading items that stand as themselves
    /// ([`standing_head`]) and not held.
    first: usize,
}

impl<'a, T: Block, S: Source<T> + ?Sized> Floors<'a, T, S> {
    fn new(of: &'a Laddered<'a, T, S>, held: &'a [usize]) -> Self {
        let (items, cost) = (of.items, of.cost);
        let holds = |index: usize| held.binary_search(&index).is_ok();
        let mut pointers = Vec::with_capacity(items.len() + 1);
        let mut kept = Vec::with_capacity(items.len() + 1);
        let mut ends = Vec::with_capacity(items.len() + 1);
        pointers.push(0);
        kept.push(0);
        ends.push(0);
        for (index, (item, ladder)) in items.iter().zip(&of.ladders).enumerate() {
            let (pointer, whole, end) = if holds(index) {
                (0, item.whole_cost(cost), ends[index])
            } else {
                (ladder.limit() as usize, 0, index + 1)
            };
            pointers.push(pointers[index] + pointer);
            kept.push(kept[index] + whole);
            ends.push(end);
        }
        let first = (standing_head(items)..items.len()).find(|&index| !holds(index)).unwrap_or(items.len()); // unwrap_or: every item past the standing head is held, so the run is empty and nothing folds
        Self { of, held, pointers, kept, ends, first }
    }

    fn holds(&self, index: usize) -> bool {
        self.held.binary_search(&index).is_ok()
    }

    /// What the oldest `count` items cost at their floor, and the fold block standing for their
    /// run when it folds.
    fn at(&self, count: usize) -> (usize, Option<T>) {
        let end = self.ends[count];
        if end <= self.first {
            return (self.pointers[count] + self.kept[count], None);
        }
        let first = self.first;
        match fold_of(self.of.source, &self.of.items[first..end], self.pointers[end] - self.pointers[first], self.of.cost) {
            Some(block) => (self.pointers[first] + self.of.cost.block(&block) + (self.pointers[count] - self.pointers[end]) + self.kept[count], Some(block)),
            None => (self.pointers[count] + self.kept[count], None),
        }
    }
}

/// Spend `grant` over `floors`' items newest first: every held item whole, every other at the most
/// detail its ladder offers that fits, by the one walk every consumer's levels are chosen by
/// ([`crate::ladder::Leveled::reduce_over`]), over the floor its oldest run's fold block gives.
fn walk<T: Block, S: Source<T> + ?Sized>(floors: &Floors<'_, T, S>, ladders: &[crate::ladder::Rungs], grant: usize) -> Allotment<T> {
    use crate::ladder::{rung, Leveled, Rungs};
    let held = |index: usize| floors.holds(index);
    let leveled = Leveled::new(
        ladders.iter().enumerate().map(|(index, ladder)| if held(index) { Rungs::whole(ladder.full()) } else { ladder.clone() }).collect(),
    );
    let raised = leveled.reduce_over(rung(grant), |count| rung(floors.at(count).0));
    let mut levels: Vec<Level> = ladders.iter().zip(&raised.rungs).enumerate().map(|(index, (ladder, &at))| if held(index) { Level::Full } else { ladder.class(at) }).collect();
    let run = raised.run;
    let (_, fold) = floors.at(run);
    if fold.is_some() {
        for index in (floors.first..floors.ends[run]).filter(|&index| !floors.holds(index)) {
            levels[index] = Level::Folded;
        }
    }
    Allotment { levels, fold }
}
