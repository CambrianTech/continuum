//! Her view as a cache (CONTINUUM-ENGINE section 6, "Her working memory is a cache"; Joel, 2026-12-13: "Every
//! personas mind must optimize its own rag or it's going to fall apart"). Two halves of one decision:
//!
//! - [`View::cached`] prices every block her view holds for `continuum_sage::decide::cases::start`, which decides
//!   whether her view keeps appending, collapses what she stopped using from one cut, or fits.
//! - [`View::relay`] carries a decision out, and measures the prefix a start keeps (a relay lowering nothing, on a copy): a start that keeps every item at the level her view holds it, lowers
//!   exactly the items the decision chose, and leads with what the engine holds, so everything before the first
//!   lowered item is reused byte for byte. No grant re-decides any other item.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use continuum_sage::decide::cases::start::{Guard, Held, Lowered, Resume, Settled, Situation, Slot, Standing};

use super::{key, GrantMismatch, Level, SourceId, Start, View};
use crate::cost::Estimate;
use crate::epoch::Block;
use crate::ladder::rung;
use crate::source::{Item, Source};

/// What her view may hold this act and what holding costs her: the measures a cache decision prices with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    /// What her grants and the room no claim took give her view, in the caller's cost.
    pub allowed: usize,
    /// What holding costs her, by the context held; `None` unpriced.
    pub hold: Option<continuum_sage::decide::cases::start::Holding>,
}

/// Her view priced for the cache decision, and the item behind each slot.
#[derive(Debug)]
pub struct Cached {
    pub situation: Situation,
    /// Per slot, the item a collapse lowers and every level below the one it holds with what it costs there, nearest
    /// first (the first is the one the situation prices); `None` for a block nothing lowers.
    slots: Vec<Option<(SourceId, Vec<(Level, u32)>)>>,
}

impl Cached {
    /// The decision carried to its end over every level each item has.
    pub fn settled(&self) -> Settled {
        continuum_sage::decide::cases::start::Start::settled(&self.situation, &|slot, below| self.below(slot, usize::from(below)).map(|(_, cost)| cost))
    }

    /// Exactly `lowered`, each at the level it was taken down to.
    pub fn lowers(&self, lowered: &[Lowered]) -> HashMap<SourceId, Level> {
        lowered
            .iter()
            .filter_map(|at| Some((self.slots.get(at.slot as usize)?.as_ref()?.0.clone(), self.below(at.slot, usize::from(at.rungs).checked_sub(1)?)?.0)))
            .collect()
    }

    /// The level `below` levels under the one slot `slot`'s item is priced at, and what it costs there.
    fn below(&self, slot: Slot, below: usize) -> Option<(Level, u32)> {
        self.slots.get(slot as usize)?.as_ref()?.1.get(below).copied()
    }
}

/// What a re-lay did: the start, and how many of the epoch's blocks it laid down again byte for byte (the engine
/// reuses them), against how many the decision predicted.
#[derive(Debug)]
pub struct Relaid {
    pub start: Start,
    pub kept_blocks: usize,
}

/// One block's bytes under its item: what a re-lay and a start compare by (`view/shown.rs` too).
pub(super) fn fingerprint<T: Block>(id: &SourceId, text: &T) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    id.hash(&mut hasher);
    text.hash(&mut hasher);
    hasher.finish()
}

impl<T: Block> View<T> {
    /// Her view priced for the cache decision, every block in `cost`: what it holds, what a collapse leaves of it, her
    /// measured chance of asking for it again at its age, whether it is her newest or her work in hand (never
    /// collapsed but by `Fit`), and whether the engine holds it, against `pricing` and the acts she has held her view
    /// as it was last laid down (her one clock, `crate::rereads`).
    pub fn cached(&self, cost: &dyn Estimate<T>, sources: &[&dyn Source<T>], pricing: Pricing) -> Result<Cached, GrantMismatch> {
        let Pricing { allowed, hold } = pricing;
        let owned: Vec<(&str, Vec<Item<T>>)> = sources.iter().map(|source| (source.name(), source.items())).collect();
        let by_id: HashMap<SourceId, (&dyn Source<T>, &Item<T>, bool)> = sources
            .iter()
            .zip(&owned)
            .flat_map(|(source, (name, items))| {
                let newest = items.len().checked_sub(1);
                items.iter().enumerate().map(move |(index, item)| (key(name, &item.key), (*source, item, item.in_hand || Some(index) == newest)))
            })
            .collect();
        // Two measured pictures (`Situation`): what she holds now, and what a re-lay lowering nothing lays down, taken
        // from the re-lay itself on a copy. Never predicted from the kinds of block a start re-renders: a prediction
        // said block 8 where the re-lay kept 78 to 90 (Aiko, the M5, 2026-12-13), and one that priced her items as she
        // held them missed that a re-lay lays a repeat or a paged read down whole (Aiko again, 2026-12-19 19:52Z).
        let now: u64 = self.epoch.events().iter().map(|event| u64::from(rung(cost.block(&event.text)))).sum();
        // An item the engine holds in any form re-prefills when it is laid down again; one that never left, or that
        // another of her views replaced on their stream (`View::displaced_by`), is an arrival.
        let sent: std::collections::HashSet<&SourceId> = self.epoch.events().iter().take(self.sent_events).map(|event| &event.source).collect();
        let mut plain = self.clone(); // cold: one copy an act at most, only when her cache decision is priced or she is over
        let relaid_from = plain.relay(cost, sources, &HashMap::new())?.kept_blocks;
        let rereads = self.motion.rereads();
        let events = plain.epoch.events();
        let mut items = Vec::with_capacity(events.len());
        let mut slots = Vec::with_capacity(events.len());
        for event in events {
            let tokens = cost.block(&event.text);
            let standing = if sent.contains(&event.source) { Standing::Sent } else { Standing::Arriving };
            // The next level down is the item's provider's to say (`Source::ladder`).
            let priced = event.element.and_then(|_| by_id.get(&event.source)).filter(|_| !event.retired).and_then(|(source, item, protected)| {
                let ladder = source.ladder(item, cost);
                let below: Vec<(Level, u32)> = std::iter::successors(ladder.below(event.level), |(level, _)| ladder.below(*level)).collect();
                (!below.is_empty()).then_some((*item, *protected, below))
            });
            match priced {
                Some((item, protected, below)) => {
                    let collapsed = below[0].1;
                    items.push(Held { tokens: rung(tokens), collapsed: collapsed.min(rung(tokens)), hazard: rereads.hazard(rereads.age(item.id())).per_act(), guard: if protected { Guard::Protected } else { Guard::Open }, standing });
                    slots.push(Some((event.source.clone(), below)));
                }
                None => {
                    items.push(Held { tokens: rung(tokens), collapsed: rung(tokens), hazard: None, guard: Guard::Protected, standing });
                    slots.push(None);
                }
            }
        }
        let relaid_from = Slot::try_from(relaid_from).unwrap_or(Slot::MAX); // unwrap_or: past u32 blocks, every cut is before it
        // Where a checkpoint of her state stands in what the re-lay keeps as it was: her settled front, and her view's
        // end as the engine holds it (`view/settled.rs`: a hybrid mind resumes only from a checkpoint). The engine
        // keeps more (the view end before, a ladder below); it does not publish them, so a cut is priced from the
        // ones her view names and never cheaper than it is. None stands past what the engine holds of her view.
        let slot = |events: usize| Slot::try_from(events.min(self.sent_events)).ok().filter(|at| *at <= relaid_from);
        let resume = Resume::Checkpoints([slot(self.settled), slot(self.sent_events)].into_iter().flatten().collect()); // cold: two slots, once per priced decision
        // This act included: she holds her view through it whatever is decided.
        let acts = rereads.epoch_acts() + 1;
        Ok(Cached { situation: Situation { items, now, hold, acts, allowed: rung(allowed), relaid_from, resume }, slots })
    }

    /// Carry out a cache decision: a start that keeps every item of `sources` at the level her view holds it, each item
    /// in `lowered` at the level given, led by what the engine holds (`lead_with_what_held`).
    pub fn relay(&mut self, cost: &dyn Estimate<T>, sources: &[&dyn Source<T>], lowered: &HashMap<SourceId, Level>) -> Result<Relaid, GrantMismatch> {
        // Every level that is not whole, lowest precedence first: an item named nowhere is held whole (`held_level`).
        let mut levels: HashMap<SourceId, Level> = HashMap::new();
        levels.extend(self.withheld.iter().map(|id| (id.clone(), Level::Pointer)));
        levels.extend(self.summarized.iter().map(|id| (id.clone(), Level::Summary)));
        levels.extend(self.collapsed.iter().map(|id| (id.clone(), Level::Pointer)));
        levels.extend(self.folded.iter().map(|id| (id.clone(), Level::Folded)));
        levels.extend(self.log.iter().map(|entry| (entry.id.clone(), entry.level)));
        levels.extend(lowered.iter().map(|(id, level)| (id.clone(), *level)));
        let before: Vec<u64> = self.epoch.events().iter().map(|event| fingerprint(&event.source, &event.text)).collect();
        let level_of = |id: &SourceId| levels.get(id).map_or(Level::Full, |level| *level); // map_or: an item held at no lower level is held whole
        // Every source is granted its whole: the pinned levels decide, and the log never refolds.
        let start = self.start_over(cost, Vec::new(), sources, |claims| vec![usize::MAX; claims.len()], Some(&level_of))?;
        let kept_blocks = before.iter().zip(self.epoch.events()).take_while(|(held, event)| **held == fingerprint(&event.source, &event.text)).count();
        self.decide(kept_blocks);
        Ok(Relaid { start, kept_blocks })
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::Fake;
    use continuum_sage::decide::cases::start::Action;

    /// Every source granted its whole.
    fn all(claims: &[super::super::Claim]) -> Vec<usize> {
        claims.iter().map(|claim| claim.full).collect()
    }

    // what this catches: a view over what she may hold re-rendered from grants, so items before the one that had to go
    // changed level and the engine re-prefilled everything after the first (Aiko, the M5, 2026-12-13: 458k collapsed to
    // 74,792 tokens, the prefix kept only to message 44). The cut collapses from the big result on; the block before it
    // is laid down again byte for byte, her newest stays whole, and nothing is refused.
    #[test]
    fn a_relay_keeps_every_block_before_its_cut() -> Result<(), GrantMismatch> {
        // `a` is the newest of its own source: protected, so the oldest-first cut starts at `b`.
        let mut intro = Fake::new("intro", 0);
        intro.push("a", &"a".repeat(1_000));
        let mut results = Fake::new("results", 0);
        for (key, size) in [("b", 50_000), ("c", 1_000), ("d", 1_000)] {
            results.push(key, &key.repeat(size));
        }
        let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&intro, &results], all)?;
        view.sent();
        let unpriced = |allowed| Pricing { allowed, hold: None };
        let cached = view.cached(&crate::cost::Chars, &[&intro, &results], unpriced(10_000))?;
        let settled = cached.settled();
        assert_eq!(settled.action, Action::Collapse { from: 1 }, "unpriced, oldest first: the first item that frees anything");
        let relaid = view.relay(&crate::cost::Chars, &[&intro, &results], &cached.lowers(&settled.lowered))?;
        assert_eq!(relaid.kept_blocks, 1, "the block before the cut is reused");
        let texts: Vec<&String> = view.render().collect();
        assert_eq!(texts[0], &"a".repeat(1_000));
        assert!(texts[1].starts_with("[b:"), "the cut is at its pointer: {:?}", texts[1]);
        assert_eq!(texts[2], &"c".repeat(1_000), "only until she fits: what follows stays whole");
        assert_eq!(texts[3], &"d".repeat(1_000), "her newest stays whole");
        // Nothing fits whole: every item collapses, her newest too, and it is still sent.
        let fit = view.cached(&crate::cost::Chars, &[&intro, &results], unpriced(10))?;
        let settled = fit.settled();
        assert_eq!(settled.action, Action::Fit);
        assert!(fit.lowers(&settled.lowered).len() >= 2);
        Ok(())
    }

    // what this catches: an item standing in her log at its summary, priced as lowerable to its pointer while the
    // re-lay laid her log down as it stood, so the collapse freed nothing and was decided again at her next act (Aris,
    // the M5, 2026-12-19 18:00:38Z and 18:08:34Z: 305 then 284 lowered, 505 blocks kept from a cut at 5).
    #[test]
    fn a_relay_lowers_an_item_standing_in_her_log() -> Result<(), GrantMismatch> {
        let mut results = Fake::shaped("results", 0);
        results.push("b", &"abcdefghijklmno\n".repeat(3_000));
        results.push("c", &"c".repeat(1_000));
        let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results], all)?;
        view.sent();
        let b = key("results", "b");
        view.relay(&crate::cost::Chars, &[&results], &HashMap::from([(key("results", "b"), Level::Summary)]))?;
        assert!(view.log.iter().any(|entry| entry.id == b && entry.level == Level::Summary), "her oldest collapsed item stands in her log at its summary");
        let summarized = view.chars();
        view.sent();
        let relaid = view.relay(&crate::cost::Chars, &[&results], &HashMap::from([(key("results", "b"), Level::Pointer)]))?;
        assert!(view.render().any(|text| text.starts_with("[b:")), "the logged item is at its pointer");
        assert!(view.render().all(|text| !text.contains("lines between")), "its summary is gone from her view");
        assert!(view.chars() < summarized, "the collapse freed what it priced: {} of {summarized}", view.chars());
        assert_eq!(relaid.kept_blocks, 0, "the cut is at the lowered entry");
        // Priced again, nothing is left to lower: the decision cannot repeat.
        let cached = view.cached(&crate::cost::Chars, &[&results], Pricing { allowed: 10, hold: None })?;
        assert!(cached.lowers(&cached.settled().lowered).get(&b).is_none(), "an item at its pointer is not lowered again");
        Ok(())
    }

    // what this catches: an older version of an item, superseded later in her view, charged as held whole and never
    // freed. The decision then predicted twice what a re-lay left, lowered items it had no need to (her newest under
    // `Fit`), and left the latest version unpriced, so the next act collapsed again from the same cut (Atlas, the M5,
    // 2026-12-19 18:57:50Z then 19:04:19Z: 209 lowered, then 76 more from cut 329; Codex's fixture on 6f44fc83b2:
    // predicted 21,061 against 1,061 realized).
    #[test]
    fn a_superseded_version_is_freed_by_the_re_lay_that_drops_it() -> Result<(), GrantMismatch> {
        for allowed in [30_000, 10_000] {
            let mut results = Fake::new("results", 0);
            results.push("a", &"a".repeat(1_000));
            results.push("b", &"b".repeat(20_000));
            results.push("c", &"c".repeat(1_000));
            let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results], all)?;
            view.sent();
            results.push("b", &"B".repeat(20_000));
            view.advance(&[&results]);
            view.sent();
            let held = view.chars();
            let cached = view.cached(&crate::cost::Chars, &[&results], Pricing { allowed, hold: None })?;
            let settled = cached.settled();
            let lowers = cached.lowers(&settled.lowered);
            view.relay(&crate::cost::Chars, &[&results], &lowers)?;
            assert_eq!((view.chars(), view.chars()), (held - settled.cost.frees as usize, settled.cost.holds as usize), "at {allowed}: her view holds what the decision predicted");
            // Laid down, it is what a re-lay lays down: decided again on the same sources, nothing is left to do.
            let again = view.cached(&crate::cost::Chars, &[&results], Pricing { allowed, hold: None })?;
            assert_eq!((again.situation.relaid(), again.situation.relaid_from as usize, again.settled().action), (again.situation.held(), again.situation.items.len(), Action::Keep), "at {allowed}: a second re-lay changes nothing");
            assert!(view.render().any(|text| text.len() == 1_000 && text.starts_with('c')), "at {allowed}: her newest is not lowered for room the old version gave back");
            let whole = view.render().any(|text| text.len() == 20_000);
            if allowed == 30_000 {
                // Dropping the old version alone fits her: nothing is lowered.
                assert!(lowers.is_empty() && whole, "the superseded version going is enough: {:?}", settled.lowered);
            } else {
                // Past that, the latest version is the one lowered, in the same decision.
                assert!(!whole, "the version she holds now is the one a collapse lowers");
            }
        }
        Ok(())
    }

    // what this catches: a restored view priced as if a re-lay would change it. Saved and read back with her sources
    // unchanged, a re-lay lowering nothing lays down exactly what she holds, block for block, so nothing is offered but
    // keeping it (restart fidelity, apart from the re-lay's own idempotence above; Codex, 2026-12-19).
    #[test]
    fn a_restored_view_re_lays_as_she_held_it() -> Result<(), Box<dyn std::error::Error>> {
        let mut results = Fake::shaped("results", 0);
        results.push("a", &"abcdefghijklmno\n".repeat(3_000));
        results.push("b", "newer");
        results.push("c", "newest");
        let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results], all)?;
        view.relay(&crate::cost::Chars, &[&results], &HashMap::from([(key("results", "a"), Level::Summary)]))?;
        view.sent();
        let restored: View<String> = serde_json::from_str(&serde_json::to_string(&view)?)?; // boundary: disk format, the checkpoint a restored view reads back
        let cached = restored.cached(&crate::cost::Chars, &[&results], Pricing { allowed: 1_000_000, hold: None })?;
        assert_eq!((cached.situation.relaid(), cached.situation.relaid_from as usize), (cached.situation.held(), cached.situation.items.len()));
        assert_eq!(cached.settled().action, Action::Keep);
        Ok(())
    }

    // what this catches: the same defect from the decision's side (Codex's reproduction on 443c94c435): a logged
    // summary the decision lowers to its pointer, where the re-lay kept 2 blocks and her view still held 1,456.
    #[test]
    fn a_settled_collapse_of_a_logged_summary_frees_what_it_priced() -> Result<(), GrantMismatch> {
        let mut results = Fake::shaped("results", 0);
        results.push("a", &"abcdefghijklmno\n".repeat(3_000));
        results.push("b", "newest");
        let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results], all)?;
        view.relay(&crate::cost::Chars, &[&results], &HashMap::from([(key("results", "a"), Level::Summary)]))?;
        view.sent();
        let held = view.chars();
        let cached = view.cached(&crate::cost::Chars, &[&results], Pricing { allowed: 80, hold: None })?;
        let settled = cached.settled();
        assert_eq!(settled.action, Action::Collapse { from: 0 });
        view.relay(&crate::cost::Chars, &[&results], &cached.lowers(&settled.lowered))?;
        assert_eq!(view.chars(), held - settled.cost.frees as usize, "her view holds what the decision predicted");
        assert!(view.render().any(|text| text == "newest"), "her newest is laid down as it was");
        Ok(())
    }

    // what this catches: a view priced as held by the engine after another of her views was served on the stream that
    // held it (Benchy, the M5, 2026-12-24 22:59:34Z: priced as holding 228,690 tokens of a room's view; the engine
    // shared 9,771 with it and laid the whole view down again). Held, dropping a superseded version waits until holding
    // it can have paid for the re-prefill; displaced, the same re-lay costs none and is taken, and what the two views
    // begin with alike is still held.
    #[test]
    fn a_view_another_displaced_prices_its_re_lay_at_no_re_prefill() -> Result<(), GrantMismatch> {
        let mut intro = Fake::new("intro", 0);
        intro.push("a", &"a".repeat(1_000));
        let mut results = Fake::new("results", 0);
        results.push("b", &"b".repeat(20_000));
        results.push("c", &"c".repeat(1_000));
        let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&intro, &results], all)?;
        view.sent();
        results.push("b", &"B".repeat(20_000));
        view.advance(&[&intro, &results]);
        view.sent();
        // One held token costs 0.02 prefill tokens an act at any context.
        let pricing = Pricing { allowed: 1_000_000, hold: Some(continuum_sage::decide::cases::start::Holding { per_token_s: 0.02, prefill_intercept_s: 1.0, prefill_slope_s: 0.0 }) };
        let held = view.cached(&crate::cost::Chars, &[&intro, &results], pricing)?;
        assert_eq!(held.settled().action, Action::Keep, "held: what dropping 20,000 saves an act has not paid for laying her view down again");
        // Her view of another room, beginning with the same block, is served on the same stream.
        let mut elsewhere = Fake::new("elsewhere", 0);
        elsewhere.push("z", &"z".repeat(5_000));
        let (other, _) = View::start(&crate::cost::Chars, Vec::new(), &[&intro, &elsewhere], all)?;
        let before = view.held_total(&crate::cost::Chars);
        assert!(view.displaced_by(&other), "it held more than the two begin with alike");
        assert_eq!((before, view.held_total(&crate::cost::Chars)), (42_000, 1_000), "a window keeps only what the engine still holds of it");
        assert!(!view.displaced_by(&other), "displaced once: nothing more is lost");
        let displaced = view.cached(&crate::cost::Chars, &[&intro, &results], pricing)?;
        let mut standing = displaced.situation.items.iter().map(|item| item.standing);
        assert_eq!(standing.next(), Some(Standing::Sent), "what both views begin with is still held");
        assert!(standing.all(|standing| standing == Standing::Arriving), "the rest is laid down again whatever she does");
        assert_eq!(view.held_events(), (1, 4), "one event of the four her view has");
        let settled = displaced.settled();
        assert_eq!((settled.action, settled.cost.reprefills), (Action::Relay, 0), "displaced: the superseded version goes at no re-prefill");
        Ok(())
    }
}
