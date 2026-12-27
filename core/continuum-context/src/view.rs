//! One mind's view: an epoch fed by her sources.
//!
//! Within an epoch every act only appends: the items whose rendering changed. Turnover is
//! the only rewrite. At a start the caller's one allocator grants each source a budget, in the
//! caller's cost (the price it charges the final prompt with), between its floor (its items folded into one block when the source folds, else
//! each collapsed to its pointer) and its want (every item in full); the view spends it newest
//! first, each item at the most detail that fits: whole, its summary (a coarser level, like a
//! mipmap), its pointer, or folded with the oldest run. Those choices hold for the
//! epoch, and an item that arises mid-epoch (her next act's result) arrives in full unless
//! the act's admission ([`View::readmit`]) gives it a coarser level. So collapse happens once, at a start, never as a
//! cut in the middle of an epoch. WHEN to turn over (the window filling, a revocation, a
//! new tool surface) is the caller's policy, read from [`View::chars`] and
//! [`View::appended_per_act`].

use std::collections::HashSet;

use crate::epoch::{Block, Epoch, Mark, Observed, SourceId};
use crate::cost::Estimate;
use crate::motion::{fingerprint, Motion};
use crate::source::{Item, Source};

mod advance;
mod allot;
mod append;
mod attributed;
mod cache;
mod decided;
mod generated;
mod held;
mod log;
mod lowered;
mod repeat;
mod settled;
mod shown;
mod tail;
pub use generated::HerTurn;
pub use attributed::{Attributed, Exclusion, ShownAttribution};
pub use shown::{NewOccurrence, Showing, Shown};
pub use tail::Judged;

use allot::allot;
pub use crate::level::Level;
pub use advance::{start_grants, StartDepth, StartGrants};
pub use cache::{Cached, Pricing, Relaid};
pub use decided::Decided;
pub use allot::floor;

/// The item key a source's fold block is observed under: no source keys an item with it.
const FOLD_KEY: &str = "(folded)";

/// One source as the allocator sees it at an epoch start, every size priced by the caller's cost
/// (`crate::cost`), the unit its grants come back in.
#[derive(Clone, Debug, PartialEq)]
pub struct Claim {
    pub source: String,
    pub priority: u8,
    /// What the source costs at its least ([`floor`]): one fold block when the source folds
    /// its items, else every item collapsed to its pointer.
    pub floor: usize,
    /// What the source costs in full: its want. A folded item still wants its whole.
    pub full: usize,
    /// Its newest item in full, with every item her work in hand holds open (`Item::in_hand`): the
    /// newest end a start never collapses when it fits.
    pub newest: usize,
    /// What of its floor her collapsed log already lays down byte for byte.
    pub logged: usize,
    /// What the engine holds of it from the live epoch (the events its last sent prompt carried,
    /// every version it superseded included): computed once and resident. An act granting less turns the epoch over and re-prefills
    /// the whole view behind it (on the M5, 2026-11-10, 65% of all re-prefilled tokens, an epoch
    /// every second act: the act's other claims took back the reserve a start had left). 0 at a
    /// start, which recomputes anyway.
    pub held: usize,
    /// Its items carry acts, so a re-read of one is measured (`crate::rereads`).
    pub instrumented: bool,
    /// What a deeper start could collapse, newest first, with her measured re-read chance for each
    /// (`crate::depth`): every item but the newest not yet in her log.
    pub collapsible: Vec<crate::depth::Collapsible>,
}

impl Claim {
    /// This source as the depth choice weighs it (`crate::depth::choose`): `share` is what the
    /// caller's rule gives it, in the same cost as the claim.
    pub fn growing(&self, share: usize) -> crate::depth::Growing<'_> {
        crate::depth::Growing { share, base: self.floor + self.newest, logged: self.logged, instrumented: self.instrumented, collapsible: &self.collapsible }
    }
}

/// The allocator answered for a different number of sources than it was asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GrantMismatch {
    pub claims: usize,
    pub grants: usize,
}

impl std::fmt::Display for GrantMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the allocator granted {} sources' budgets for {} claims", self.grants, self.claims)
    }
}

impl std::error::Error for GrantMismatch {}

/// What one act appended to the view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Advance {
    pub items: usize,
    pub chars: usize,
    /// Arrivals rendered as a repeat of an occurrence held whole (CONTINUUM-ENGINE section 5 invariant 4): the
    /// health line's repeats.
    pub repeats: usize,
}

/// What an epoch start rendered: the one full re-prefill an epoch costs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub epoch: u64,
    pub chars: usize,
    /// Items the grants collapsed to their pointers for this epoch.
    pub collapsed: usize,
    /// Items the grants rendered at their summary for this epoch.
    pub summarized: usize,
    /// Items the grants folded into their source's one block for this epoch.
    pub folded: usize,
    /// Previously held items promoted above their old level to summary or full.
    pub restored_items: usize,
    /// Rendered characters in those promoted items, not a measure of useful learning.
    pub restored_chars: usize,
    /// Characters of her collapsed log this start laid down again as they were.
    pub log_kept_chars: usize,
    /// The log folded at this start: a source's logged history alone outgrew its grant, so every
    /// item was re-decided from scratch (the one full re-prefill the log costs).
    pub log_folded: bool,
    /// Characters of her log this start dropped because their source was absent from it: charged
    /// to no one, so never laid down.
    pub log_dropped_chars: usize,
}

/// One block she was shown, as the view rendered it (`View::receipt`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Rendered {
    pub source: SourceId,
    /// The occurrence it renders; `None` for a fold block, which stands for a range.
    pub element: Option<crate::cause::ElementId>,
    pub level: Level,
    pub version: u32,
    /// A superseding notice for a source that ended.
    pub retired: bool,
    pub chars: usize,
}

/// What one submitted prompt showed her, in prompt order (the view's half of the render receipt).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Receipt {
    pub epoch: u64,
    pub items: Vec<Rendered>,
}

/// Serializable, so a mind's view survives her restart with the rest of her volatile state:
/// restored, it renders the same bytes, and the engine's saved page for it still matches.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct View<T: Block> {
    epoch: Epoch<T>,
    /// Items rendered as their pointer for this epoch; every other item renders in full.
    collapsed: HashSet<SourceId>,
    /// Items rendered as their summary for this epoch. Absent in a view saved before levels.
    #[serde(default)]
    summarized: HashSet<SourceId>,
    /// Items inside their source's fold block for this epoch: they never arrive on their own
    /// until a start raises them. Absent in a view saved before folding.
    #[serde(default)]
    folded: HashSet<SourceId>,
    /// Items rendered as a repeat of an occurrence held whole this epoch. A repeat shows its
    /// content only by reference, so it is never a read of a whole ([`View::renders`]). Absent in
    /// a view saved before repeats, which held none.
    #[serde(default)]
    repeats: HashSet<SourceId>,
    /// Items whose element her epoch already shows whole under another key (her act's tail showed
    /// act k; her actions now offer it as `#k`): one element, one occurrence, so the item never
    /// arrives again as its source renders it until a start re-renders everything, and she read it
    /// where it was shown ([`View::renders`]). Absent in a view saved before the tail joined the
    /// view, which covered nothing.
    #[serde(default)]
    covered: HashSet<SourceId>,
    /// Items of a source the start's allocation SHED for want of its floor ([`View::withhold`]):
    /// they wait for a start that funds them, never arriving on their own mid-epoch. A shed
    /// source's backlog arriving whole on the next act appended 270k chars and turned the epoch
    /// over on every other act (Atlas, the M5, 2026-11-07: `thoughts:287/270351`). Its items
    /// that arise after the start arrive as any new item does. Absent in a view saved before it,
    /// which withheld nothing.
    #[serde(default)]
    withheld: HashSet<SourceId>,
    /// What her priced cache decision lowered (`view/lowered.rs`): the ceiling every later start renders those items
    /// under. Absent in a view saved before it, which holds no such ceiling.
    #[serde(default)]
    lowered: lowered::Lowered,
    /// Her collapsed history, in the order it collapsed, each block as first rendered: laid down
    /// again byte for byte at every start (`view/log.rs`). Absent in a view saved before it, which
    /// starts its log at its next start.
    #[serde(default = "Vec::new")]
    log: Vec<log::Logged<T>>,
    /// Characters each act of this epoch appended, in order.
    appended: Vec<usize>,
    /// How each source moved across this view's starts; carried over every turnover and
    /// restart, it orders the next start. Absent in a view saved before it existed.
    #[serde(default)]
    motion: Motion,
    /// Per source, the key of the newest item this epoch's start folded ([`View::fold_edge`]):
    /// every item of that source up to it renders only inside its fold block, so its owner may let
    /// it leave RAM. Absent in a view saved before it, which names no edge.
    #[serde(default)]
    fold_edges: std::collections::BTreeMap<String, String>,
    /// Where this act's appends began, until its prompt is sent: what [`View::readmit`]
    /// redoes. Never saved: a restored view has no unsent act.
    #[serde(skip)]
    act: Option<Mark>,
    /// What the last sent prompt showed her, until the request that carried it is served:
    /// taken there ([`View::take_submitted`]), so a prompt the engine never accepted is never
    /// receipted. Never saved: a restored view has nothing in flight.
    #[serde(skip)]
    submitted: Option<Receipt>,
    /// How many of this epoch's events the last sent prompt carried: what the engine holds of it.
    /// 0 from a start until its first send, and in a restored view until its next: an epoch the
    /// engine has not received holds nothing a claim must keep ([`Claim::held`]).
    #[serde(default)]
    sent_events: usize,
    /// What the engine has served of her, for naming what a prompt shows her for the first time (`view/shown.rs`).
    /// Never saved: a restored view does not know, and says so.
    #[serde(skip)]
    served: shown::Served,
    /// The cache decision that started this epoch, until a prompt carrying it is served ([`View::sent`], which her
    /// owner calls where the engine answered; `view/decided.rs`).
    /// Never saved: a restored view's prompt is compared against no decision.
    #[serde(skip)]
    decision: Option<decided::Decision>,
    /// The tail of the prompt handed to the engine and not yet answered (`view/tail.rs`, [`View::offer_tail`]): its
    /// order is fixed from the hand-over, so her next act holds it before anything new arrives. Saved, so a restart
    /// extends the prompt her saved page was prefilling. Absent in a view saved before it, which had none in flight.
    #[serde(default = "Vec::new")]
    offered: Vec<tail::Judged<T>>,
    /// Her last prompt was handed to the engine and no act of hers has been answered since ([`View::unanswered`]). Saved:
    /// a restart is what most often leaves one. False in a view saved before it, which is sized as before.
    #[serde(default)]
    unanswered: bool,
    /// What the last append added, per source, in order: which source appended how many items and
    /// characters, so a re-append of a whole history names its source (card ef0b04e4: 2,195 items,
    /// 57.9M chars on one advance after a restart). Never saved: it describes one act.
    #[serde(skip)]
    last_by_source: Vec<SourceAdvance>,
    /// How many of this epoch's events lead her prompt as its settled front: the boundary a checkpoint is worth
    /// most at, because the next start is most likely to render everything before it again ([`View::settled_front`]).
    /// 0 in a view saved before it: the head alone until its next start.
    #[serde(default)]
    settled: usize,
    /// Where her newest generated turn stands (`view/generated.rs`): saved with the view, so a restart follows it.
    #[serde(default)]
    generated: Option<generated::Placed>,
}

/// One source's share of an append.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SourceAdvance {
    pub source: String,
    pub items: usize,
    pub chars: usize,
}

fn key(source: &str, item: &str) -> SourceId {
    SourceId::new(source, item)
}

fn claim<T: Block>(cost: &dyn Estimate<T>, source: &dyn Source<T>, items: &[Item<T>], rereads: &crate::rereads::Rereads) -> Claim {
    Claim {
        source: source.name().to_owned(),
        priority: source.priority(),
        floor: floor(cost, source, items),
        full: items.iter().map(|item| item.whole_cost(cost)).sum(),
        newest: newest_end(cost, items),
        logged: 0,
        held: 0,
        instrumented: items.iter().any(|item| item.act().is_some()),
        collapsible: crate::depth::collapsible(items, rereads, cost),
    }
}

/// What a start keeps whole when it fits: the newest item, and every item her work in hand holds
/// open (`Item::in_hand`), each at its whole.
fn newest_end<T: Block>(cost: &dyn Estimate<T>, items: &[Item<T>]) -> usize {
    let Some((newest, older)) = items.split_last() else {
        return 0; // a source with no items has no newest end
    };
    newest.whole_cost(cost) + older.iter().filter(|item| item.in_hand).map(|item| item.whole_cost(cost)).sum::<usize>()
}

impl Claim {
    /// Its weight in the window's one allocation: its source's priority scaled by how often she
    /// asks again for what it would collapse, `priority x (1 + re-reads per act)`, the sum of her
    /// measured re-read rate over its collapsible items. A source she keeps re-reading from wins
    /// room from one she does not (the M5, 2026-11-09: her acts and her 300k-token conversation
    /// split the room evenly at priority 5 while 70-90% of her file reads re-read one 3-5 acts
    /// old). Unmeasured ages add nothing, so an unmeasured source keeps its priority.
    pub fn weight(&self) -> u8 {
        let rereads: f64 = self.collapsible.iter().filter_map(|item| item.hazard.per_act()).sum();
        (f64::from(self.priority) * (1.0 + rereads)).round().min(f64::from(u8::MAX)) as u8
    }
}

/// What each source would claim at an epoch start, without starting one, priced by `cost`: the
/// caller's one allocation weighs these beside its own claims and hands its grants back to
/// [`View::start`] / [`View::turn_over`]. With no view there is no measured re-read: a fresh
/// clock's, every age Unmeasured.
pub fn claims<T: Block>(cost: &dyn Estimate<T>, sources: &[&dyn Source<T>]) -> Vec<Claim> {
    let fresh = crate::rereads::Rereads::default();
    sources.iter().map(|source| claim(cost, *source, &source.items(), &fresh)).collect()
}

impl<T: Block> View<T> {
    /// The first epoch. `allocate` answers each claim with a grant in `cost`, the caller's price
    /// of a block (the one it charges the final prompt with): the start keeps within each grant
    /// as `cost` prices what it renders, never through a converted unit.
    pub fn start(
        cost: &dyn Estimate<T>,
        head: Vec<T>,
        sources: &[&dyn Source<T>],
        allocate: impl FnOnce(&[Claim]) -> Vec<usize>,
    ) -> Result<(Self, Start), GrantMismatch> {
        Self::begin(cost, head, sources, allocate, Carried { id: 1, motion: Motion::default(), previous: None, log: Vec::new(), pinned: None, ceiling: None }).map_err(|refused| refused.0)
    }

    /// Replace this epoch with a fresh one rendered from the sources' current state at the
    /// grants the allocator makes now, in `cost`.
    pub fn turn_over(
        &mut self,
        cost: &dyn Estimate<T>,
        head: Vec<T>,
        sources: &[&dyn Source<T>],
        allocate: impl FnOnce(&[Claim]) -> Vec<usize>,
    ) -> Result<Start, GrantMismatch> {
        self.start_over(cost, head, sources, allocate, None)
    }

    fn start_over(
        &mut self,
        cost: &dyn Estimate<T>,
        head: Vec<T>,
        sources: &[&dyn Source<T>],
        allocate: impl FnOnce(&[Claim]) -> Vec<usize>,
        pinned: Option<&dyn Fn(&SourceId) -> Level>,
    ) -> Result<Start, GrantMismatch> {
        let motion = std::mem::take(&mut self.motion);
        let log = std::mem::take(&mut self.log);
        let lowered = std::mem::take(&mut self.lowered);
        let (next, mut start) = match Self::begin(cost, head, sources, allocate, Carried { id: self.epoch.id() + 1, motion, previous: Some(&self.epoch), log, pinned, ceiling: Some(&lowered) }) {
            Ok(begun) => begun,
            Err(refused) => {
                let (mismatch, motion, log) = *refused;
                self.motion = motion;
                self.log = log;
                self.lowered = lowered;
                return Err(mismatch);
            }
        };
        for event in next.epoch.events() {
            if !event.retired && event.element.is_some() && self.restores(&event.source, &event.level) {
                start.restored_items += 1;
                start.restored_chars += event.text.chars();
            }
        }
        let served = self.served.carried(self.epoch.events(), next.epoch.events());
        *self = next;
        self.served = served;
        self.lowered = lowered;
        Ok(start)
    }

    /// Whether a start that renders the item `id` at `level` shows her more of it than this epoch holds: whole, or a
    /// summary of what it holds as a pointer. An epoch only appends, so after a squeezed start her items stay
    /// collapsed while the window has room for them (Aiko, the M5, 2026-10-29: her last fifteen results as handles in
    /// a 42k-char prompt on a 55k-token window); the start her view next takes gives each the most that fits, and
    /// one she asks for again before then arrives whole at her tail. A view that fits is never started over to
    /// restore (`Start::restored_items` counts what a start gave back). A folded item that rises only to its pointer
    /// is not a restore: the fold block already covers that line (Cormac).
    fn restores(&self, id: &SourceId, level: &Level) -> bool {
        // A withheld item holds nothing: any rise past a pointer gives her back what the shed took.
        if self.withheld.contains(id) {
            return level.detail() > Level::Pointer.detail();
        }
        (self.epoch.holds(id) || self.folded.contains(id))
            && level.detail() > self.held_level(id).detail()
            && level.detail() > Level::Pointer.detail()
    }

    fn held_level(&self, id: &SourceId) -> Level {
        if self.folded.contains(id) {
            Level::Folded
        } else if self.collapsed.contains(id) {
            Level::Pointer
        } else if self.summarized.contains(id) {
            Level::Summary
        } else {
            Level::Full
        }
    }

    /// Render a start: her sources in the order `motion` measured (`Motion::rank`), her collapsed
    /// log laid down again as it was with what collapses now appended to it (`view/log.rs`), and
    /// every block placed so the start shares the longest prefix with the epoch it replaces
    /// (`previous`, [`lead_with_what_held`]). A refusal hands `motion` and the log back.
    #[allow(clippy::type_complexity)] // the refusal returns what it was handed: the mismatch, the measurements and the log
    fn begin(
        cost: &dyn Estimate<T>,
        head: Vec<T>,
        sources: &[&dyn Source<T>],
        allocate: impl FnOnce(&[Claim]) -> Vec<usize>,
        carried: Carried<'_, T>,
    ) -> Result<(Self, Start), Box<(GrantMismatch, Motion, Vec<log::Logged<T>>)>> {
        let Carried { id, mut motion, previous, log, pinned, ceiling } = carried;
        motion.close_epoch();
        let arranged = log::arrange(cost, &motion, sources, &log);
        {
            let views: Vec<(&str, &[Item<T>])> = arranged.sources.iter().zip(&arranged.items).map(|(source, items)| (source.name(), items.as_slice())).collect();
            motion.rereads_mut().start(&views);
        }
        let grants = allocate(&arranged.claims);
        if grants.len() != arranged.claims.len() {
            return Err(Box::new((GrantMismatch { claims: arranged.claims.len(), grants: grants.len() }, motion, log)));
        }
        let granted: std::collections::HashMap<&str, usize> = arranged.sources.iter().zip(&grants).map(|(source, grant)| (source.name(), *grant)).collect();
        // The log folds when a source's logged history alone outgrows what this start grants it:
        // everything is re-decided from scratch once, and the log starts again from what this
        // start collapses.
        // Her log as this start charged it: an absent source's entries leave with it.
        let mut log_dropped_chars = 0;
        let log: Vec<log::Logged<T>> = log
            .into_iter()
            .zip(&arranged.retained)
            .filter_map(|(entry, kept)| {
                if !kept {
                    log_dropped_chars += entry.text.chars();
                }
                kept.then_some(entry)
            })
            .collect();
        let folds = arranged.logged.iter().zip(&grants).any(|(logged, grant)| logged > grant);
        let (mut log, mut arranged) = if folds { (Vec::new(), log::arrange(cost, &motion, sources, &[])) } else { (log, arranged) };
        if let Some(level_of) = pinned {
            log::lower(&mut log, &mut arranged, level_of);
        }
        let mut view = Self {
            epoch: Epoch::new(id, head),
            collapsed: HashSet::new(),
            summarized: HashSet::new(),
            folded: HashSet::new(),
            repeats: HashSet::new(),
            covered: HashSet::new(),
            withheld: HashSet::new(),
            lowered: lowered::Lowered::default(),
            log: Vec::new(),
            appended: Vec::new(),
            motion: Motion::default(),
            fold_edges: std::collections::BTreeMap::new(),
            act: None,
            submitted: None,
            sent_events: 0,
            served: shown::Served::default(),
            decision: None,
            offered: Vec::new(),
            unanswered: false,
            last_by_source: Vec::new(),
            settled: 0,
            generated: None,
        };
        for entry in &log {
            match entry.level {
                Level::Summary => view.summarized.insert(entry.id.clone()),
                Level::Folded => {
                    view.folded.extend(entry.covers.iter().cloned());
                    true
                }
                _ => view.collapsed.insert(entry.id.clone()),
            };
        }
        let sources_n = arranged.sources.len();
        let logged_level: std::collections::HashMap<SourceId, Level> =
            log.iter().flat_map(|entry| std::iter::once((entry.id.clone(), entry.level)).chain(entry.covers.iter().map(|id| (id.clone(), Level::Folded)))).collect();
        let mut fresh_log: Vec<log::Logged<T>> = Vec::new();
        let mut planned_by_source: Vec<Vec<Planned<T>>> = Vec::with_capacity(sources_n);
        for (index, (source, items)) in arranged.sources.iter().zip(arranged.items).enumerate() {
            let name = source.name();
            let grant = granted.get(name).copied().unwrap_or(0).saturating_sub(arranged.logged[index]); // unwrap_or: every arranged source was granted (the allocator answered for each)
            let allot::Allotment { mut levels, mut fold } = match pinned {
                Some(level_of) => allot::pinned(&**source, &items, |item| level_of(&key(name, &item.key))),
                None => allot(&**source, &items, grant, cost),
            };
            // The grants allot; what her priced decision lowered stays under its ceiling (a re-lay pins every level).
            if let (None, Some(ceiling)) = (pinned, ceiling) {
                ceiling.hold(name, &items, &mut levels);
            }
            let fold_run: Vec<String> = items.iter().zip(&levels).filter(|(_, level)| **level == Level::Folded).map(|(item, _)| item.key.clone()).collect();
            // A fold block stands for its run: private when any item it covers is.
            let fold_visibility = items.iter().zip(&levels).filter(|(_, level)| **level == Level::Folded).fold(crate::perceived::Visibility::Shared, |seen, (item, _)| seen.with(item.visibility));
            if let Some(newest) = fold_run.last() {
                view.fold_edges.insert(name.to_owned(), newest.clone());
            }
            let mut rendered: Vec<(u64, usize)> = log.iter().filter(|entry| entry.source == name).map(|entry| (fingerprint(entry.id.key(), &entry.text), entry.text.chars())).collect();
            let mut planned = Vec::new();
            // Her oldest collapsed run is logged, up to the first item this start keeps whole.
            let mut oldest = true;
            let mut fold_at: Option<(bool, usize)> = None;
            for (mut item, level) in items.into_iter().zip(levels) {
                let id = key(name, &item.key);
                let element = item.id();
                let item_key = item.key.clone(); // its fingerprint after the level consumed it; once per item per start
                let visibility = item.visibility;
                let attribution = item.attribution.take(); // moved: the block carries it, the item is consumed below
                if let Some(held) = logged_level.get(&id) {
                    // Logged: it stands in her log; only a rise past what it holds there renders it
                    // again, at that level, its log entry kept.
                    if !(level.detail() > held.detail() && level.detail() > Level::Pointer.detail()) {
                        continue;
                    }
                    view.collapsed.remove(&id);
                    view.folded.remove(&id);
                    view.summarized.remove(&id);
                }
                let text = match level {
                    // A start re-renders every item as itself: no repeat or page is allotted here.
                    Level::Full | Level::Repeat { .. } | Level::Page => {
                        oldest = false;
                        Some(crate::source::whole(&**source, item))
                    }
                    Level::Summary | Level::Pointer => {
                        if level == Level::Summary { view.summarized.insert(id.clone()) } else { view.collapsed.insert(id.clone()) };
                        let text = if level == Level::Summary { item.summary } else { item.pointer };
                        match text {
                            // Written to the log once, as rendered now.
                            Some(text) if oldest && !logged_level.contains_key(&id) => {
                                rendered.push((fingerprint(&item_key, &text), text.chars()));
                                fresh_log.push(log::Logged { source: name.to_owned(), id: id.clone(), element: Some(element), level, text, covers: Vec::new(), visibility });
                                None
                            }
                            text => text,
                        }
                    }
                    // The run is the contiguous oldest: its block renders once, where its oldest
                    // item stood, naming the range it held at this start; logged when it is her
                    // oldest history and holds an item her log did not.
                    Level::Folded => {
                        view.folded.insert(id.clone());
                        match fold_at {
                            Some((true, at)) => fresh_log[at].covers.push(id),
                            Some((false, _)) => {}
                            None => {
                                if let Some(block) = fold.take() {
                                    rendered.push((fingerprint(FOLD_KEY, &block), block.chars()));
                                    let block_id = log::fold_id(name, fold_run.first().map_or("", String::as_str), fold_run.last().map_or("", String::as_str)); // map_or: a fold block always has a run
                                    if oldest {
                                        fold_at = Some((true, fresh_log.len()));
                                        fresh_log.push(log::Logged { source: name.to_owned(), id: block_id, element: None, level, text: block, covers: vec![id], visibility: fold_visibility });
                                    } else {
                                        fold_at = Some((false, 0));
                                        planned.push(Planned { source: index, id: block_id, element: None, level, text: block, visibility: fold_visibility, attribution: None });
                                    }
                                }
                            }
                        }
                        continue;
                    }
                };
                if let Some(text) = text {
                    rendered.push((fingerprint(&item_key, &text), text.chars()));
                    planned.push(Planned { source: index, id, element: Some(element), level, text, visibility, attribution });
                }
            }
            motion.record(name, rendered);
            planned_by_source.push(planned);
        }
        let log_kept_chars: usize = log.iter().map(|entry| entry.text.chars()).sum();
        let mut all_log = log;
        all_log.extend(fresh_log);
        // The log stands where the measured order put it: as one unit, its blocks in the order
        // they collapsed.
        let log_blocks: Vec<Planned<T>> = all_log
            .iter()
            .map(|entry| Planned { source: sources_n, id: entry.id.clone(), element: entry.element, level: entry.level, text: entry.text.clone(), visibility: entry.visibility, attribution: None }) // her log names no review: what it holds is collapsed history, and a prompt places no correction from it
            .collect();
        let mut planned: Vec<Planned<T>> = Vec::new();
        let mut log_blocks = Some(log_blocks);
        for (index, blocks) in planned_by_source.into_iter().enumerate() {
            if index == arranged.log_at {
                planned.extend(log_blocks.take().unwrap_or_default()); // unwrap_or_default: laid once
            }
            planned.extend(blocks);
        }
        planned.extend(log_blocks.take().unwrap_or_default()); // unwrap_or_default: the log stands last when no source follows it
        let laid = lead_with_what_held(planned, previous);
        let mut order: Vec<String> = Vec::with_capacity(sources_n + 1);
        let mut front = settled::Front::new(view.epoch.chars());
        for block in laid {
            let name = arranged.sources.get(block.source).map_or(log::LOG, |source| source.name()); // map_or: the index past the sources is her log
            if !order.iter().any(|seen| seen == name) {
                order.push(name.to_owned());
            }
            let chars = block.text.chars();
            view.epoch.observe(crate::epoch::Sighting { source: block.id, element: block.element, level: block.level, text: block.text, visibility: block.visibility, attribution: block.attribution });
            front.laid(name, chars, view.epoch.events().len(), &motion);
        }
        view.settled = front.events();
        // Sources that rendered nothing keep their place after the ones that did.
        for name in arranged.sources.iter().map(|source| source.name()).chain([log::LOG]) {
            if !order.iter().any(|seen| seen == name) {
                order.push(name.to_owned());
            }
        }
        motion.started_in(order);
        view.motion = motion;
        view.log = all_log;
        let start = Start {
            epoch: id,
            chars: view.epoch.chars(),
            collapsed: view.collapsed.len(),
            summarized: view.summarized.len(),
            folded: view.folded.len(),
            restored_items: 0,
            restored_chars: 0,
            log_kept_chars,
            log_folded: folds,
            log_dropped_chars,
        };
        Ok((view, start))
    }

    /// Append what changed in each source since the last act, each item at the rendering its
    /// epoch start chose. An item first seen mid-epoch arrives in full: the allocator weighs
    /// it at the next start.
    /// Whether her view shows `source`'s item `item` this epoch, whole or as its summary. A
    /// collapsed item renders at most its pointer, which is not reading it: the read receipt
    /// (her room cursor) only advances through what this answers true for.
    pub fn renders(&self, source: &str, item: &str) -> bool {
        let id = key(source, item);
        (self.epoch.holds(&id) && !self.collapsed.contains(&id) && !self.repeats.contains(&id)) || self.covered.contains(&id)
    }

    /// Whether `id` is held whole this epoch: rendered at its whole level, not collapsed,
    /// summarized, folded or a repeat. What a repeat may point at.
    fn holds_whole(&self, id: &SourceId) -> bool {
        let held = self.epoch.holds(id)
            && !self.collapsed.contains(id)
            && !self.summarized.contains(id)
            && !self.folded.contains(id)
            && !self.repeats.contains(id);
        // Her tail showed its element whole, under the tail's key.
        held || self.covered.contains(id)
    }

    /// The sources this epoch's start SHED (the allocation could not grant their floor): every
    /// item each holds now waits for a later start that funds it, as a folded item waits, instead
    /// of arriving whole at the next [`advance`](View::advance), which turned the epoch over at once
    /// and measured the backlog as one act's growth, so the start after it reserved nothing.
    /// A start that shows one counts it restored (`Start::restored_items`). Called right after the start that shed
    /// them; a later start re-decides each.
    pub fn withhold(&mut self, shed: &[&dyn Source<T>]) {
        for source in shed {
            let name = source.name();
            self.withheld.extend(source.items().iter().map(|item| key(name, &item.key)));
        }
    }

    pub fn advance(&mut self, sources: &[&dyn Source<T>]) -> Advance {
        self.act = Some(self.epoch.mark());
        let advance = self.append(sources, None);
        // Her re-requests, aged against what this act shows her (`crate::rereads`).
        let mut rereads = std::mem::take(self.motion.rereads_mut());
        rereads.act(sources, |source, item| self.holds_whole(&key(source, item)));
        *self.motion.rereads_mut() = rereads;
        advance
    }

    /// Redo this act's append within `limit` for the whole view, priced by the caller's `cost` (the
    /// unit `limit` and `oversized` are in), reducing only an
    /// arrival that is itself `oversized`: larger than a start would grant it, so a turnover
    /// would reduce it too. It arrives at its summary if that fits, else its pointer, and keeps
    /// that level for the epoch. Every other arrival stays whole even when the view is then
    /// still over `limit`: the caller turns over, which shrinks the OLDEST items, never her
    /// newest (goal 7; Cormac on #5422: a 3k read into a nearly full view must not come back as
    /// an outline she reads again). An item without a pointer arrives whole regardless.
    /// `None` when no unsent act is held (a start, a restored view, or an act already
    /// [`sent`](View::sent)).
    ///
    /// This is admission, the alternative to a turnover: an arrival larger than what the act
    /// grants her view (a whole 760-line file read, 51,827 chars) used to arrive in full and
    /// start a new epoch, the one full re-prefill (Aiko, the M5, 2026-10-25: 11 turnovers in
    /// 43 acts). Reduced, it costs its outline or pointer, she can reopen it by its key, and
    /// the epoch keeps appending.
    pub fn readmit(&mut self, cost: &dyn Estimate<T>, sources: &[&dyn Source<T>], limit: usize, oversized: usize) -> Option<Advance> {
        let mark = self.act?;
        self.epoch.rewind(mark);
        self.appended.pop();
        Some(self.append(sources, Some(Admission { limit, oversized, cost })))
    }

    /// What the whole view costs, head included, priced by `cost`.
    fn cost(&self, cost: &dyn Estimate<T>) -> usize {
        self.epoch.render().map(|block| cost.block(block)).sum()
    }

    /// The prompt rendered from this act was sent: the engine may now hold every token of it,
    /// so nothing may rewind past it and [`View::readmit`] answers `None` until the next act.
    pub fn sent(&mut self) {
        self.sent_events = self.epoch.events().len();
        self.served.through(self.epoch.events().len());
        self.decision = None; // a prompt that carried it was served: the next one re-lays nothing for it
        self.act = None;
        self.submitted = Some(self.receipt());
    }

    /// The receipt of the last sent prompt, once: the caller takes it where the request that
    /// carried it was served, and drops it when the request failed.
    pub fn take_submitted(&mut self) -> Option<Receipt> {
        self.submitted.take()
    }

    /// How many of her prompt's leading messages (the head, then this epoch's first events) are its settled front:
    /// where the next start's prompt is expected to keep the most, so where her checkpoint is worth most.
    pub fn settled_front(&self) -> usize {
        self.epoch.head_len() + self.settled
    }

    /// The view in order: the head, then every item as it arrived.
    pub fn render(&self) -> impl Iterator<Item = &T> {
        self.epoch.render()
    }

    /// [`Self::render`] with who may read each block: what a capture projects her prompt by.
    pub fn render_visible(&self) -> impl Iterator<Item = (&T, crate::perceived::Visibility)> {
        self.epoch.render_visible()
    }

    /// Where the blocks hers alone sit in [`Self::render`]'s order, each with the source it is from.
    pub fn private_at(&self) -> impl Iterator<Item = (usize, &SourceId)> {
        self.epoch.private_at()
    }

    /// What she is shown, in prompt order: each block after the head with its occurrence, the
    /// level the view rendered it at, its version and its size. Taken where the prompt is
    /// SUBMITTED (the caller binds owner, memory incarnation and request there), never at
    /// rendering: a prompt built but not accepted was not seen (HER-TOOLS, the render receipt).
    pub fn receipt(&self) -> Receipt {
        Receipt {
            epoch: self.epoch.id(),
            items: self
                .epoch
                .events()
                .iter()
                .map(|event| Rendered {
                    source: event.source.clone(),
                    element: event.element,
                    level: event.level,
                    version: event.version,
                    retired: event.retired,
                    chars: event.text.chars(),
                })
                .collect(),
        }
    }

    /// How each source moved across this view's starts.
    pub fn motion(&self) -> &Motion {
        &self.motion
    }

    /// The key of `source`'s newest item this epoch's start folded, `None` when it folded none:
    /// every item of `source` up to it (its items are oldest first, the fold run their contiguous
    /// oldest) renders only inside a fold block until a later start, so its owner may let it leave
    /// RAM. Measured by the start that allotted it, never a count. O(1).
    pub fn fold_edge(&self, source: &str) -> Option<&str> {
        self.fold_edges.get(source).map(String::as_str)
    }

    /// `source`'s items that `left` names have left their owner for good (archived): forget them as
    /// folded and as covered by her log's fold blocks. The blocks' text stays as it was rendered, so
    /// the prefix does not move; only the ids go, or the view would hold one id per item she ever
    /// had. O(folded + covered), paid by the start whose fold edge released them.
    pub fn release(&mut self, source: &str, left: impl Fn(&str) -> bool) {
        let gone = |id: &SourceId| id.is_of(source) && left(id.key());
        self.folded.retain(|id| !gone(id));
        self.lowered.release(gone);
        for entry in &mut self.log {
            entry.covers.retain(|id| !gone(id));
        }
    }

    pub fn epoch_id(&self) -> u64 {
        self.epoch.id()
    }

    /// What the last append added, per source (sources that appended nothing are absent).
    pub fn last_advance_by_source(&self) -> &[SourceAdvance] {
        &self.last_by_source
    }

    /// Characters the whole view costs, superseded versions included.
    pub fn chars(&self) -> usize {
        self.epoch.chars()
    }

    /// Characters held by versions a later version superseded: what the next turnover frees.
    pub fn superseded_chars(&self) -> usize {
        self.epoch.superseded_chars()
    }

    /// The median characters one act of this epoch appended; `None` before its first act.
    /// The caller's growth reserve when it sizes the next start.
    pub fn appended_per_act(&self) -> Option<usize> {
        let mut acts = self.appended.clone();
        acts.sort_unstable();
        acts.get(acts.len() / 2).copied()
    }
}

/// An act's admission ([`View::readmit`]): the whole view within `limit`, reducing only an arrival
/// whose whole is over `oversized`, both in the caller's `cost`.
struct Admission<'a, T> {
    limit: usize,
    oversized: usize,
    cost: &'a dyn Estimate<T>,
}

/// What a start carries over from the view it replaces: its epoch id, her measured motion, the
/// epoch it shares a prefix with (`None` at a view's first start) and her collapsed log.
struct Carried<'a, T> {
    id: u64,
    motion: Motion,
    previous: Option<&'a Epoch<T>>,
    log: Vec<log::Logged<T>>,
    /// A re-lay's level for every item (`view/cache.rs`), in place of the grants' allotment.
    pinned: Option<&'a dyn Fn(&SourceId) -> Level>,
    /// What her priced decision lowered before this start: the grants' allotment stays under it (`view/lowered.rs`).
    ceiling: Option<&'a lowered::Lowered>,
}

/// One block a start renders: which source (its index in the start's order), its id, its level
/// and its bytes.
struct Planned<T> {
    source: usize,
    id: SourceId,
    element: Option<crate::cause::ElementId>,
    level: Level,
    text: T,
    visibility: crate::perceived::Visibility,
    attribution: Option<Box<crate::attribution::Attribution>>,
}

/// A start's blocks in the order that shares the most with the epoch it replaces: the previous
/// epoch's blocks, in its order, for as long as this start renders each of them byte for byte,
/// then every other block in the start's order (its sources most stable first, each source's
/// items in their own order). The engine reuses a prompt only up to its first difference, so
/// every unchanged block the previous prompt led with is reused in place, however the measured
/// order would have ranked it, and the first block it holds in new bytes follows them, so its
/// unchanged front is reused too (the M5, 2026-11-06: 13 turnovers, every one resumed from the
/// system head alone because the start's front moved). A source's items never pass one another:
/// a block of the previous epoch is reused only when everything its source lays down before it
/// already was. `previous` is `None` at a view's first start.
fn lead_with_what_held<T: Block>(planned: Vec<Planned<T>>, previous: Option<&Epoch<T>>) -> Vec<Planned<T>> {
    let Some(previous) = previous else {
        return planned;
    };
    let at: std::collections::HashMap<&SourceId, usize> = planned.iter().enumerate().map(|(index, block)| (&block.id, index)).collect();
    // The next block each source may lay down: its blocks are contiguous in `planned`, in order.
    let mut next: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    for (index, block) in planned.iter().enumerate() {
        next.entry(block.source).or_insert(index);
    }
    let mut lead = Vec::new();
    for event in previous.events() {
        let Some(&index) = at.get(&event.source) else {
            break; // the previous prompt held a block this start does not render: the prefix ends
        };
        let block = &planned[index];
        if next.get(&block.source) != Some(&index) {
            break;
        }
        // The same block in new bytes ends the reuse. It is laid right where it stood when the
        // measured order puts it next anyway: the engine still reuses its bytes up to their first
        // difference (a card appended at a list's end keeps the whole list before it). A block
        // the order has moved behind others is not pulled back to the front.
        if block.text != event.text {
            if (0..index).all(|earlier| lead.contains(&earlier)) {
                lead.push(index);
            }
            break;
        }
        lead.push(index);
        next.insert(block.source, index + 1);
    }
    let led: HashSet<usize> = lead.iter().copied().collect();
    let mut slots: Vec<Option<Planned<T>>> = planned.into_iter().map(Some).collect();
    let mut laid: Vec<Planned<T>> = lead.iter().filter_map(|&index| slots[index].take()).collect();
    laid.extend(slots.into_iter().enumerate().filter(|(index, _)| !led.contains(index)).filter_map(|(_, block)| block));
    laid
}

#[cfg(test)]
mod tests;
