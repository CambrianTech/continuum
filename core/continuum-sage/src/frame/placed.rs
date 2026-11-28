//! `Placed<D>`: the one wrapper that makes any frame entry's scratch a placer ask (ONE-FRAME-ONE-MEMORY.md, "Making
//! each entry fit"). No leaf talks to the placer: this prepares the entry's ask, reads where it stands, records the
//! capacity revision it was granted at, and keeps custody until the entry's fence, then releases it once.
//!
//! The placer core is synchronous (`apply`, then `settle`, then the changed tables), so a wrapper is a plain owner of
//! one ask: nothing waits, a booking is the ask itself left waiting, woken when the placer grants it.

use crate::place::{Act, AskId, Domain, Generation, Need, PlacerCore, Quantity, Refusal, Status};

/// Where an entry's scratch stands with the placer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing<Q> {
    /// Nothing asked.
    Unasked,
    /// Granted at this capacity revision: the entry may run; custody is held until `spent`.
    Granted { revision: u64 },
    /// Waiting for room: a booking on the placer's grant.
    Waiting,
    /// Above what the place could ever give, every movable holding moved.
    Never { need: Q, capacity: Q },
    /// The ledger refused an act on it: a defect in this wrapper's use of the placer, reported as itself.
    Refused(Refusal),
    /// Held by an earlier incarnation of its owner.
    Stale,
    /// Its place is one the placer has not been told of, or its ask is gone from the owner's table.
    Unplaced,
}

/// One entry's scratch, as a placer ask on one place.
pub struct Placed<D: Domain> {
    ask: AskId,
    generation: Generation,
    place: D::Place,
    asked: Option<D::Quantity>,
    granted_at: Option<u64>,
}

/// What the placer says of a place for `fit`: the room an owner could be granted now, and what the place could ever
/// give (the bound for `Infeasible`). `None` for a place it has not been told of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room<Q> {
    pub now: Q,
    pub ours: Q,
}

impl<D: Domain> Placed<D> {
    pub fn new(ask: AskId, generation: Generation, place: D::Place) -> Self {
        Self { ask, generation, place, asked: None, granted_at: None }
    }

    /// The place's room for this entry's owner, as the ledger answers it.
    pub fn room(&self, core: &PlacerCore<D>) -> Option<Room<D::Quantity>> {
        let ledger = core.ledger();
        Some(Room { now: ledger.room_for(self.ask.owner, self.place)?, ours: ledger.accounts(self.place)?.capacity })
    }

    /// Ask for `amount` on its place at `priority` (the lane's importance): prepared and settled now, so the
    /// answer is read at once. An ask already standing for the same amount is not asked again.
    pub fn ask(&mut self, core: &mut PlacerCore<D>, amount: D::Quantity, priority: u8) {
        if self.asked == Some(amount) {
            return;
        }
        if self.asked.is_some() {
            core.apply(&Act::Unwind(self.ask)); // a repriced entry asks afresh: the earlier amount returns
        }
        core.apply(&Act::Prepare { ask: self.ask, generation: self.generation, needs: vec![Need { place: self.place, amount }] });
        core.settle();
        // only a waiting ask carries a priority (the ledger refuses one for a claim already granted): it lets the law
        // ask lower holdings to shrink for it
        if matches!(core.status(self.ask), Some(Status::Waiting { .. })) {
            core.apply(&Act::Prioritize { ask: self.ask, priority });
        }
        core.settle();
        self.asked = Some(amount);
        self.granted_at = None;
    }

    /// Where the ask stands now; a grant is stamped with `revision`, the capacity revision it was first seen at.
    pub fn standing(&mut self, core: &PlacerCore<D>, revision: u64) -> Standing<D::Quantity> {
        if self.asked.is_none() {
            return Standing::Unasked;
        }
        match core.status(self.ask) {
            Some(Status::Granted(_) | Status::Committed | Status::Shrink { .. }) => Standing::Granted { revision: *self.granted_at.get_or_insert(revision) },
            Some(&Status::Never { need, capacity, .. }) => Standing::Never { need, capacity },
            Some(Status::Waiting { .. }) => Standing::Waiting,
            Some(&Status::Refused(refusal)) => Standing::Refused(refusal),
            Some(Status::Stale | Status::Retired) => Standing::Stale,
            Some(Status::Unknown { .. }) | None => Standing::Unplaced,
        }
    }

    /// The entry's fence landed: its scratch is spent and returns, once.
    pub fn spent(&mut self, core: &mut PlacerCore<D>) {
        if self.asked.take().is_some() {
            core.apply(&Act::Commit(self.ask));
            core.apply(&Act::Release(self.ask));
            core.apply(&Act::Forget(self.ask));
            core.settle();
        }
        self.granted_at = None;
    }

    /// The entry will not run on this ask: whatever it prepared returns.
    pub fn withdraw(&mut self, core: &mut PlacerCore<D>) {
        if self.asked.take().is_some() {
            core.apply(&Act::Unwind(self.ask));
            core.apply(&Act::Forget(self.ask));
            core.settle();
        }
        self.granted_at = None;
    }
}

impl<Q: Quantity> Room<Q> {
    /// In the frame's bytes.
    pub fn bytes(self) -> (crate::place::Bytes, crate::place::Bytes) {
        (crate::place::Bytes(self.now.units()), crate::place::Bytes(self.ours.units()))
    }
}
