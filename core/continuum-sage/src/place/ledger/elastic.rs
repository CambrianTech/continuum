//! Room by priority (UNIFIED-PAGING.md, "Room by priority"; Joel, 2026-11-26: "The memory really needs to
//! make room by priority. Only some are fixed size."). A committed holding may be elastic on a place: it
//! runs on anything from its floor up to what it holds, at a priority. When the first wait on a place is
//! short there, the ledger shares the place's budget by the one flexbox among every holding and that wait,
//! and asks each elastic holding the sharing leaves smaller to shrink to its share. It is a request, never a
//! reclamation: the holder shrinks after its own fenced release (`Ledger::shrink`), and only then is the wait
//! granted, from bytes that are free.
//!
//! - A holding not marked elastic is fixed: it keeps everything it holds (weights, a turn in flight).
//! - A wait with no priority asks nothing of anyone: it waits for what frees by itself.
//! - Shrinks are asked only when they would let the wait fit; a wait that could not fit even then asks
//!   no one to give up anything for it.
//! - The sharing's order is the flex passes': floors, then each holding's current size and the wait's need
//!   in priority order, so a wait outranks only the holdings below it.
//!
//! Every priority here is an input the law sets from measurements (a mind's temperature, a wait's age:
//! Cormac, 15:55Z), never a constant this file picks.
//!
//! Both ways (Joel, 2026-12-07: "Systems that only reduce usually trend to smallest"): an elastic holding also
//! declares `want`, the most it can use. When no wait is on the physical memory a place draws on, the place's room
//! is shared by the same flexbox among the elastic holdings below their want, in priority order, and each is
//! offered its share: the offer is charged to it first, so nothing is ever used past its charge. That room is the
//! one rule's (`room.rs`): the place's own free room bounded by its pool's, less every floor still lacking, because
//! an offer is a grant. A holder that takes less gives the rest back as any shrink does, and declares its want
//! anew; a wait arriving later asks it back by the shrink law.

use super::super::claim::{ClaimId, Owner};
use super::super::flex::{Flex, Flexbox, Landed, Share};
use super::super::quantity::Quantity;
use super::{Ledger, Refusal, Stage};

/// Ask a holding to shrink on a place to `to`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShrinkTo<P, Q> {
    pub id: ClaimId,
    pub place: P,
    pub to: Q,
}

/// Offer a holding room on a place up to `to`: already charged to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrowTo<P, Q> {
    pub id: ClaimId,
    pub place: P,
    pub to: Q,
}

/// One elastic holding as declared: it runs on `floor` up to `want` on `place`, at `priority`.
#[derive(Debug, Clone, Copy)]
struct Declared<P, Q> {
    id: ClaimId,
    place: P,
    floor: Q,
    want: Q,
    priority: u8,
}

/// The law's inputs and its scratch, reused across passes.
#[derive(Debug)]
pub(super) struct Law<P, Q> {
    /// Elastic holdings, as declared.
    elastic: Vec<Declared<P, Q>>,
    /// Waits' priorities.
    priorities: Vec<(ClaimId, u8)>,
    flexbox: Flexbox,
    claims: Vec<Flex<Q>>,
    holders: Vec<(ClaimId, Q)>,
    shares: Vec<Share<Q>>,
}

impl<P, Q> Default for Law<P, Q> {
    fn default() -> Self {
        Self { elastic: Vec::new(), priorities: Vec::new(), flexbox: Flexbox::default(), claims: Vec::new(), holders: Vec::new(), shares: Vec::new() }
    }
}

impl<P: Copy + PartialEq + std::fmt::Debug, Q: Quantity> Ledger<P, Q> {
    /// Mark committed claim `id` elastic on `place`: it can run on `floor` up to `want` there, at `priority`.
    /// Refused for a claim not committed or not on the place, a floor above what it holds there, or a want
    /// below its floor.
    pub fn elastic(&mut self, id: ClaimId, place: P, floor: Q, want: Q, priority: u8) -> Result<(), Refusal> {
        let held = self.committed_on(id, place)?;
        if floor > held || want < floor {
            return Err(Refusal::NotOnPlace(id));
        }
        self.law.elastic.retain(|declared| (declared.id, declared.place) != (id, place));
        self.law.elastic.push(Declared { id, place, floor, want, priority });
        Ok(())
    }

    /// What elastic holdings of owners other than `asker` hold past their floors on `at`'s accounts: on `at` itself,
    /// and on each place drawing on it. Each runs on its floor, so this much is the law's to ask back: a floor
    /// outranks it (`room.rs`, "Floors first"). The asker's own holdings are left out: shrinking one to fill its own
    /// floor leaves that floor as unfilled as before, and one it names as freed would be counted as given back and
    /// as still there (Cormac's review of #6568).
    pub(super) fn past_floors(&self, at: P, asker: Owner) -> u64 {
        self.law
            .elastic
            .iter()
            .filter(|declared| declared.place == at || self.pool_of(declared.place) == Some(at))
            .filter_map(|declared| match self.claims.get(&declared.id) {
                Some(Stage::Committed { owner, held, .. }) if *owner != asker => held.iter().find(|need| need.place == declared.place).map(|need| need.amount.units().saturating_sub(declared.floor.units())),
                _ => None,
            })
            .fold(0u64, u64::saturating_add)
    }

    /// Give waiting claim `id` a priority: from now on its shortfall may ask lower holdings to shrink.
    /// Refused for a claim that is not waiting.
    pub fn prioritize(&mut self, id: ClaimId, priority: u8) -> Result<(), Refusal> {
        if !self.waiting.iter().any(|wait| wait.id == id) {
            return Err(Refusal::UnknownClaim(id));
        }
        self.law.priorities.retain(|(at, _)| *at != id);
        self.law.priorities.push((id, priority));
        Ok(())
    }

    /// The shrinks that would let each place's first short, prioritized wait fit, written to `out`
    /// (cleared first). A pass over every place told; a few holdings and a few waits each.
    pub fn shrinks(&mut self, out: &mut Vec<ShrinkTo<P, Q>>) {
        out.clear();
        self.law.elastic.retain(|declared| matches!(self.claims.get(&declared.id), Some(Stage::Committed { .. })));
        self.law.priorities.retain(|(id, _)| self.waiting.iter().any(|wait| wait.id == *id));
        for at in 0..self.places.len() {
            let (place, accounts) = self.places[at];
            let free = accounts.free().units();
            let Some((need, priority)) = self.waiting.iter().find_map(|wait| {
                let need = wait.needs.iter().find(|need| need.place == place && need.amount.units() > free)?;
                let priority = self.law.priorities.iter().find(|(id, _)| *id == wait.id).map(|(_, priority)| *priority)?;
                Some((need.amount, priority))
            }) else {
                continue;
            };
            self.share_for(place, accounts.budget, need, priority, out);
        }
    }

    /// Share `place`'s `budget` among its holdings and a wait of `need` at `priority`; push the shrinks
    /// that would let the wait fit.
    fn share_for(&mut self, place: P, budget: Q, need: Q, priority: u8, out: &mut Vec<ShrinkTo<P, Q>>) {
        let Some(accounts) = self.accounts(place) else { return };
        let law = &mut self.law;
        law.claims.clear();
        law.holders.clear();
        let mut elastic_held = 0u64;
        for declared in law.elastic.iter().filter(|declared| declared.place == place) {
            let Some(holds) = held_on(&self.claims, declared.id, place) else { continue };
            elastic_held = elastic_held.saturating_add(holds.units());
            law.holders.push((declared.id, holds));
            law.claims.push(Flex { priority: declared.priority, floor: declared.floor, min: holds, max: holds, required: true });
        }
        if law.holders.is_empty() {
            return; // nothing on this place can give anything back
        }
        // everything else charged here (fixed holdings, retired ones, claims prepared) keeps all it has
        let fixed = Q::of(accounts.held.units().saturating_add(accounts.prepared.units()).saturating_sub(elastic_held));
        law.claims.push(Flex { priority: u8::MAX, floor: fixed, min: fixed, max: fixed, required: true });
        // its need is its min, never its floor: floors are granted before priority is weighed, and a wait has
        // no floor on anyone else's memory
        law.claims.push(Flex { priority, floor: Q::of(0), min: need, max: need, required: false });
        let wait = law.claims.len() - 1;
        law.flexbox.share(budget, &law.claims, |a, b| a.cmp(&b), &mut law.shares);
        if law.shares[wait].landed != Landed::Satisfied {
            return; // even with every elastic holding at its share the wait would not fit: ask no one
        }
        for (&(id, holds), share) in law.holders.iter().zip(&law.shares) {
            if share.amount < holds {
                out.push(ShrinkTo { id, place, to: share.amount });
            }
        }
    }

    /// The room each place's elastic holdings below their want are offered, where no wait is on the physical
    /// memory it draws on: written to `out` (cleared first), each offer charged to its holding before it is written.
    pub fn grows(&mut self, out: &mut Vec<GrowTo<P, Q>>) {
        out.clear();
        self.law.elastic.retain(|declared| matches!(self.claims.get(&declared.id), Some(Stage::Committed { .. })));
        for at in 0..self.places.len() {
            let (place, _) = self.places[at];
            // an offer is a grant: what is shared is the room the one rule gives no owner in particular (the
            // pool's too, floors first), never the place's own account alone
            let Some(free) = self.spare(place) else { continue };
            // a wait on that physical memory comes first: room goes to holdings only when every wait there is granted
            let memory = self.root(place);
            if free.units() == 0 || self.waiting.iter().any(|wait| wait.needs.iter().any(|need| self.root(need.place) == memory)) {
                continue;
            }
            let law = &mut self.law;
            law.claims.clear();
            law.holders.clear();
            let mut growing_held = 0u64;
            for declared in law.elastic.iter().filter(|declared| declared.place == place) {
                let Some(holds) = held_on(&self.claims, declared.id, place) else { continue };
                if declared.want <= holds {
                    continue;
                }
                growing_held = growing_held.saturating_add(holds.units());
                law.holders.push((declared.id, holds));
                law.claims.push(Flex { priority: declared.priority, floor: holds, min: declared.want, max: declared.want, required: true });
            }
            if law.holders.is_empty() {
                continue;
            }
            law.flexbox.share(Q::of(growing_held.saturating_add(free.units())), &law.claims, |a, b| a.cmp(&b), &mut law.shares);
            let from = out.len();
            for (&(id, holds), share) in law.holders.iter().zip(&law.shares) {
                if share.amount > holds {
                    out.push(GrowTo { id, place, to: share.amount });
                }
            }
            for offer in &out[from..] {
                self.charge_grow(offer.id, place, offer.to);
            }
        }
    }

    /// Charge committed claim `id` on `place` up to `to`: the room offered is its before it is offered.
    fn charge_grow(&mut self, id: ClaimId, place: P, to: Q) {
        let Some(Stage::Committed { held, .. }) = self.claims.get_mut(&id) else { return };
        let Some(on) = held.iter_mut().find(|need| need.place == place) else { return };
        let by = to.units().saturating_sub(on.amount.units());
        on.amount = to;
        self.adjust(place, |accounts| accounts.held = Q::of(accounts.held.units().saturating_add(by)));
    }

    fn committed_on(&self, id: ClaimId, place: P) -> Result<Q, Refusal> {
        match self.claims.get(&id) {
            Some(Stage::Committed { held, .. }) => held.iter().find(|need| need.place == place).map(|need| need.amount).ok_or(Refusal::NotOnPlace(id)),
            Some(_) => Err(Refusal::NotCommitted(id)),
            None => Err(Refusal::UnknownClaim(id)),
        }
    }
}

/// What committed claim `id` holds on `place`, if it holds there.
fn held_on<P: PartialEq, Q: Copy>(claims: &std::collections::HashMap<ClaimId, Stage<P, Q>>, id: ClaimId, place: P) -> Option<Q> {
    let Some(Stage::Committed { held, .. }) = claims.get(&id) else { return None };
    held.iter().find(|need| need.place == place).map(|need| need.amount)
}
