//! `Placed<D>` and its `Arbiter<D>`: how a frame entry's scratch becomes a placer ask (ONE-FRAME-ONE-MEMORY.md,
//! "Making each entry fit"). No leaf talks to the placer.
//!
//! - The `Arbiter` is the frame's one owner of the placer core: every act goes through it, is settled at once (the
//!   core is synchronous), and the tables that changed are read in the same call, so each ask's standing is recorded
//!   at the transition, with the capacity revision it happened at, never at whoever reads it next (Codex on
//!   bd08ea140a). A capacity change is a new revision.
//! - `Placed` owns one entry's ask: it prepares it, gives a waiting ask the lane's priority and changes it when the
//!   lane does (custody kept), reprices by asking afresh, and releases once at the entry's fence.

use crate::place::{Act, AskId, Asks, Domain, Generation, Need, Owner, PlacerCore, Quantity, Refusal, Status};

/// Where an entry's scratch stands with the placer, as recorded at its last transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing<Q> {
    /// Granted at this capacity revision: the entry may run; custody is held until it is spent.
    Granted { revision: u64 },
    /// Granted at `revision`, and asked to resize to `to`: shrink so a higher wait fits, or grow into room no wait needs.
    AskedToResize { revision: u64, to: Q },
    /// Waiting for room: a booking on the placer's grant.
    Waiting,
    /// Above what the place could ever give, every movable holding moved.
    Never { need: Q, capacity: Q },
    /// The ledger refused an act on it: a defect in its use of the placer, reported as itself.
    Refused(Refusal),
    /// Held by an earlier incarnation of its owner.
    Stale,
    /// Its place is one the placer has not been told of.
    Unplaced,
}

/// What the placer says of a place for `fit`: the room an owner could be granted now, and what the place could ever
/// give (the bound for `Infeasible`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room<Q> {
    pub now: Q,
    pub ours: Q,
}

/// The frame's one owner of the placer core, and the record of every ask's standing at its transition.
pub struct Arbiter<D: Domain> {
    core: PlacerCore<D>,
    revision: u64,
    standings: Vec<(AskId, Standing<D::Quantity>)>,
    changed: Vec<(Owner, Asks<D::Place, D::Quantity>)>,
}

impl<D: Domain> Default for Arbiter<D> {
    fn default() -> Self {
        Self { core: PlacerCore::default(), revision: 0, standings: Vec::new(), changed: Vec::new() }
    }
}

impl<D: Domain> Arbiter<D> {
    /// The capacity revision now.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The room the host leaves us on `place` moved, as its resource owner measured it: a new revision.
    pub fn capacity(&mut self, place: D::Place, capacity: D::Quantity, budget: D::Quantity) {
        self.revision += 1;
        self.act(&Act::Room { place, capacity, budget });
    }

    /// One act, settled, and every ask whose standing changed recorded at this revision.
    pub fn act(&mut self, act: &Act<D::Place, D::Quantity>) {
        self.core.apply(act);
        self.core.settle();
        self.core.changed(&mut self.changed);
        for (owner, Asks(rows)) in &self.changed {
            for (seq, status) in rows {
                let ask = AskId { owner: *owner, seq: *seq };
                let now = match status {
                    // a grant keeps the revision it happened at however often it is read again
                    Status::Granted(_) | Status::Committed => Standing::Granted { revision: self.granted_at(ask) },
                    &Status::Resize { to, .. } => Standing::AskedToResize { revision: self.granted_at(ask), to },
                    Status::Waiting { .. } => Standing::Waiting,
                    &Status::Never { need, capacity, .. } => Standing::Never { need, capacity },
                    &Status::Refused(refusal) => Standing::Refused(refusal),
                    Status::Stale | Status::Retired => Standing::Stale,
                    Status::Unknown { .. } => Standing::Unplaced,
                };
                match self.standings.iter_mut().find(|(at, _)| *at == ask) {
                    Some(entry) => entry.1 = now,
                    None => self.standings.push((ask, now)),
                }
            }
            // an ask gone from its owner's table (forgotten) has no standing
            self.standings.retain(|(ask, _)| ask.owner != *owner || rows.iter().any(|(seq, _)| *seq == ask.seq));
        }
    }

    /// When the ask was granted: the revision recorded at its grant, or this one when it is granted now.
    fn granted_at(&self, ask: AskId) -> u64 {
        match self.standing(ask) {
            Some(Standing::Granted { revision } | Standing::AskedToResize { revision, .. }) => revision,
            _ => self.revision,
        }
    }

    /// The ask's standing as last recorded; `None` for one never asked or forgotten.
    pub fn standing(&self, ask: AskId) -> Option<Standing<D::Quantity>> {
        self.standings.iter().find(|(at, _)| *at == ask).map(|&(_, standing)| standing)
    }

    /// A granted ask spends `amount` of what it prepared on `place` (a holder taking what it was granted): what it
    /// consumed is what a commit holds. False when the ask holds no grant, or not that much is left.
    pub fn consume(&self, ask: AskId, place: D::Place, amount: D::Quantity) -> bool {
        matches!(self.core.status(ask), Some(Status::Granted(claim)) if claim.consume(place, amount))
    }

    /// The room `owner` could be granted on `place` now, and what the place could ever give.
    pub fn room(&self, owner: Owner, place: D::Place) -> Option<Room<D::Quantity>> {
        let ledger = self.core.ledger();
        Some(Room { now: ledger.room_for(owner, place)?, ours: ledger.accounts(place)?.capacity })
    }
}

/// One entry's scratch, as a placer ask on one place.
pub struct Placed<D: Domain> {
    ask: AskId,
    generation: Generation,
    place: D::Place,
    /// What it asked for, at what priority.
    asked: Option<(D::Quantity, u8)>,
}

impl<D: Domain> Placed<D> {
    pub fn new(ask: AskId, generation: Generation, place: D::Place) -> Self {
        Self { ask, generation, place, asked: None }
    }

    /// The room this entry could be granted now.
    pub fn room(&self, arbiter: &Arbiter<D>) -> Option<Room<D::Quantity>> {
        arbiter.room(self.ask.owner, self.place)
    }

    /// Ask for `amount` at `priority` (the lane's importance). The same amount at a new priority keeps the ask and
    /// its custody, and a waiting ask takes the new priority; a new amount asks afresh, the earlier one returning.
    pub fn ask(&mut self, arbiter: &mut Arbiter<D>, amount: D::Quantity, priority: u8) {
        match self.asked {
            Some((asked, at)) if asked == amount => {
                if at != priority {
                    self.prioritize(arbiter, priority);
                    self.asked = Some((amount, priority));
                }
                return;
            }
            Some(_) => arbiter.act(&Act::Unwind(self.ask)),
            None => {}
        }
        arbiter.act(&Act::Prepare { ask: self.ask, generation: self.generation, needs: vec![Need { place: self.place, amount }] });
        self.prioritize(arbiter, priority);
        self.asked = Some((amount, priority));
    }

    /// Only a waiting ask carries a priority (the ledger refuses one for a claim already granted): it lets the law ask
    /// lower holdings to shrink for it.
    fn prioritize(&self, arbiter: &mut Arbiter<D>, priority: u8) {
        if arbiter.standing(self.ask) == Some(Standing::Waiting) {
            arbiter.act(&Act::Prioritize { ask: self.ask, priority });
        }
    }

    /// Where the ask stands, as recorded at its last transition; `None` when nothing is asked.
    pub fn standing(&self, arbiter: &Arbiter<D>) -> Option<Standing<D::Quantity>> {
        self.asked.and_then(|_| arbiter.standing(self.ask))
    }

    /// The entry's fence landed: its scratch is spent and returns, once.
    pub fn spent(&mut self, arbiter: &mut Arbiter<D>) {
        if self.asked.take().is_some() {
            arbiter.act(&Act::Commit(self.ask));
            arbiter.act(&Act::Release(self.ask));
            arbiter.act(&Act::Forget(self.ask));
        }
    }

    /// The entry will not run on this ask: whatever it prepared returns.
    pub fn withdraw(&mut self, arbiter: &mut Arbiter<D>) {
        if self.asked.take().is_some() {
            arbiter.act(&Act::Unwind(self.ask));
            arbiter.act(&Act::Forget(self.ask));
        }
    }
}

impl<Q: Quantity> Room<Q> {
    /// In the frame's bytes: (room now, what the place could ever give).
    pub fn bytes(self) -> (crate::place::Bytes, crate::place::Bytes) {
        (crate::place::Bytes(self.now.units()), crate::place::Bytes(self.ours.units()))
    }
}
