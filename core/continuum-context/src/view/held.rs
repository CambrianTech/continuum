//! What her view holds, at full detail: the measure a window is requested by.
//!
//! A start collapses items to fit the grant it was given (their pointer or summary). Measured from
//! the render, her demand is then the grant's echo: the next grant is sized from it, the next start
//! collapses more, and the window ratchets down on an idle pool (Aris on the M5, 2026-11-13, canary
//! 2b17c41df: every grant of 109,745 -> 78,241 -> 68,642 -> 47,890 -> 43,807 was 1.25 x a demand
//! measured from her collapsed view, alone on a 247,040-token pool; she re-read one file six times).
//! The codec knows each item's whole level, so it says what its collapses took away.

use std::collections::HashSet;

use super::{claim, key, Claim, View};
use crate::cost::Estimate;
use crate::epoch::Block;
use crate::source::{Item, Source};

impl<T: Block> View<T> {
    /// What each source would claim at a start, priced by `cost`, with HER measured re-read rate
    /// on each collapsible item (`Claim::collapsible`); [`claims`] has no view and so no measured
    /// re-read.
    pub fn claims(&self, cost: &dyn Estimate<T>, sources: &[&dyn Source<T>]) -> Vec<Claim> {
        sources
            .iter()
            .map(|source| {
                let items = source.items();
                Claim { held: self.held(cost, source.name(), &items), ..claim(cost, *source, &items, self.motion.rereads()) }
            })
            .collect()
    }

    /// What the engine holds of `source` from this epoch, priced by `cost`: the events the last sent prompt carried,
    /// every superseded version included (an unsent epoch holds nothing), keyed under it or rendering one of its
    /// `items`' elements under another source (her act loop joins through her tail as
    /// `tail/act/…` with her actions' element). Ownership is the element, never the source alone: counted by
    /// prefix, Aiko's actions held 125 of the 6,160 tokens her epoch sent and the price gave the rest away (the M5,
    /// 2026-12-05 03:02:13Z).
    fn held(&self, cost: &dyn Estimate<T>, source: &str, items: &[Item<T>]) -> usize {
        let elements: HashSet<crate::cause::ElementId> = items.iter().map(Item::id).collect();
        self.sent_events()
            .iter()
            .filter(|event| event.source.is_of(source) || event.element.is_some_and(|element| elements.contains(&element)))
            .map(|event| cost.block(&event.text))
            .sum()
    }

    /// Everything the engine holds of this epoch, priced by `cost`: every event the last sent prompt carried, whichever
    /// source (or none: her own turns, her tail) rendered it. The one total a turnover releases; each claim's `held` is
    /// only its share for dividing room among sources. Summed from the claims, it lost every sent event no source
    /// still offers (Atlas, the M5, 2026-12-05 03:28:43Z: claims held 3.6k of a 72k-token epoch, so the price granted
    /// her view 21,653 of the 70,087 it rendered and it turned over in a 262,144-token window).
    pub fn held_total(&self, cost: &dyn Estimate<T>) -> usize {
        self.sent_events().iter().map(|event| cost.block(&event.text)).sum()
    }

    /// The events the last sent prompt carried: an unsent epoch holds none.
    fn sent_events(&self) -> &[crate::epoch::Event<T>] {
        &self.epoch.events()[..self.sent_events.min(self.epoch.events().len())]
    }

    /// The engine was handed a prompt built on `other`, another of her views, on the stream that holds this one. An
    /// engine keeps a prompt up to the first token that differs, so it now holds of this view only the blocks the two
    /// begin with alike, and nothing of a tail offered and never answered (judged afresh, as `withdraw_tail`).
    /// Everything after them is laid down again at her next act here whatever her view does: it is no longer what a
    /// window must keep ([`View::held_total`]), and a cut in it costs no re-prefill (`view/cache.rs`). Whether
    /// anything it held was lost.
    ///
    /// Benchy and Atlas, the M5, 2026-12-24: four acts in a room whose view another room's had replaced (22:55:33Z to
    /// 23:17:19Z) were planned as if the engine held 93,553 to 287,331 tokens of it; it shared 9,739 to 10,298. Each
    /// window was held at the view's size, at 265 to 475 predicted seconds an act where the price's own peak was 25.
    pub fn displaced_by(&mut self, other: &View<T>) -> bool {
        let alike = self.sent_blocks().zip(other.epoch.render()).take_while(|(hers, theirs)| hers == theirs).count();
        let held = alike.saturating_sub(self.epoch.head_len());
        let displaced = held < self.sent_events || !self.offered.is_empty();
        self.sent_events = self.sent_events.min(held);
        self.offered.clear();
        displaced
    }

    /// How many of this epoch's events the engine holds, of how many it has: the events her last sent prompt carried,
    /// less what another of her views replaced on their stream ([`View::displaced_by`]).
    pub fn held_events(&self) -> (usize, usize) {
        (self.sent_events().len(), self.epoch.events().len())
    }

    /// Her prompt as the engine last received it: her head, then the events the last sent prompt carried.
    fn sent_blocks(&self) -> impl Iterator<Item = &T> {
        self.epoch.render().take(self.epoch.head_len() + self.sent_events().len())
    }

    /// What the items this epoch's start collapsed or summarized would add to the view at their
    /// whole level, priced by `cost`: each item's whole less what the view renders for it now
    /// (nothing, for an item that left on collapse). Added to what the view renders, it is what she
    /// holds at full detail. Folded items (the oldest run, reached by navigation), a shed source's
    /// withheld backlog and repeats (whole elsewhere in this epoch) add nothing: they are not what
    /// her view holds, and counting them inflated a need to 902,158 tokens on a 262,144-token model
    /// (Aiko, the M5, 2026-11-07).
    pub fn collapsed_growth(&self, cost: &dyn Estimate<T>, sources: &[&dyn Source<T>]) -> usize {
        sources
            .iter()
            .flat_map(|source| {
                let name = source.name().to_owned();
                source.items().into_iter().map(move |item| (key(&name, &item.key), item))
            })
            .filter(|(id, _)| (self.collapsed.contains(id) || self.summarized.contains(id)) && !self.folded.contains(id))
            .map(|(id, item)| {
                let rendered = self.epoch.events().iter().rev().find(|event| event.source == id).map_or(0, |event| cost.block(&event.text)); // map_or: an item that left on collapse renders nothing
                item.whole_cost(cost).saturating_sub(rendered)
            })
            .sum()
    }
}
