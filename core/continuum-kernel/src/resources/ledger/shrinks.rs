//! The law's shrink asks for the authority's leases (UNIFIED-PAGING.md "Room by priority", step 3 part 6):
//! a lease its holder marks elastic can be asked to give back so a higher wait fits. The core raises the ask
//! on the lease's entry (Status::Shrink, said once); the authority collects the asks due for its leases and
//! the daemon delivers each to the lease's registered holder, outside the governor lock. The ask carries the
//! lease's own id, and the fence completes through that lease's own shrink or release, once: a late or
//! repeated answer finds nothing left to settle.
//!
//! Both ways (Joel, 2026-12-07: "Systems that only reduce usually trend to smallest"): an elastic lease also
//! declares its `want`, and room no wait needs is offered to it toward that, already charged to the lease. The
//! holder takes what it can use; the rest comes back as any shrink does.

use std::sync::atomic::Ordering;

use continuum_sage::place::{Act, Asks, Bytes, Owner, Status};

use super::{LeaseError, ResourceKind, ResourceLeaseLedger};

/// How a lease may vary: from `floor` bytes up to `want`, at `priority` (lower gives back first and grows last).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Elastic {
    pub floor: u64,
    pub want: u64,
    pub priority: u8,
}

/// Room the law offers a lease: `lease_id` (of `kind`) may hold up to `to` bytes, already charged to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrowDue {
    pub ask: continuum_sage::place::AskId,
    pub lease_id: String,
    pub kind: ResourceKind,
    pub to: u64,
}

/// One lease the law asks to give back: shrink `lease_id` (of `kind`, holding `held`) to `to` bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShrinkDue {
    /// The lease's entry in the core: who it is, by id.
    pub ask: continuum_sage::place::AskId,
    pub lease_id: String,
    pub kind: ResourceKind,
    pub held: u64,
    pub to: u64,
    /// Which shrink of this lease this is: its completion settles this issue and no other.
    pub issue: u64,
}

/// How a holder's completion of a deferred shrink settled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completed {
    /// The lease now holds `remaining` bytes: what its holder measured still resident after its fence.
    Settled { remaining: u64 },
    /// Measured at nothing: its claim, lease and entry are gone, as a release. Its holder asks again before it
    /// touches the memory (no claim is kept for zero bytes, and no byte is reserved that it does not hold).
    Released,
    /// Its fence freed nothing: it keeps all it holds, declared fixed as a refusal is, and the gap goes to the
    /// elastic leases left.
    Kept,
    /// Not the shrink the law is asking now: answered already, or the lease was declared anew or offered room
    /// since. Nothing changed (Codex: a late or repeated completion, above all one after a regrowth).
    Outdated,
}

impl ResourceLeaseLedger {
    /// Complete the deferred shrink `due` with `resident`, the bytes its holder measured still held after its
    /// fence. Applied once, against the ask that is still standing: `due` is the newest shrink issued to this
    /// lease and the core's entry still asks it to shrink to `due.to`. The bytes freed are what the lease held past `resident`, never more.
    pub fn complete_shrink(&mut self, due: &ShrinkDue, resident: u64) -> Result<Completed, LeaseError> {
        let held = self.leases.get(&due.lease_id).ok_or_else(|| LeaseError::MissingLease { lease_id: due.lease_id.clone() })?;
        let had = self.held_bytes(held);
        let standing = held.ask() == due.ask && held.shrink_issued == due.issue && due.to < had && matches!(self.core.status(due.ask), Some(Status::Resize { to, .. }) if to.0 == due.to);
        if !standing {
            return Ok(Completed::Outdated);
        }
        if resident >= had {
            self.refused(&due.lease_id)?;
            return Ok(Completed::Kept);
        }
        Ok(match self.shrink(&due.lease_id, had - resident)? {
            0 => Completed::Released,
            remaining => Completed::Settled { remaining },
        })
    }

    /// Mark `lease_id` elastic: the law may ask it to give back down to `elastic.floor`.
    pub fn make_elastic(&mut self, lease_id: &str, elastic: Elastic) -> Result<(), LeaseError> {
        let held = self.leases.get_mut(lease_id).ok_or_else(|| LeaseError::MissingLease { lease_id: lease_id.to_owned() })?;
        held.shrink_issued += 1; // declared anew: a shrink asked before no longer stands
        let (ask, kind) = (held.ask(), held.meta.kind);
        self.core.apply(&Act::Elastic { ask, place: kind, floor: Bytes(elastic.floor), want: Bytes(elastic.want), priority: elastic.priority });
        self.tell();
        Ok(())
    }

    /// `lease_id`'s holder refused to give back: it keeps everything it holds, declared as the law declares a
    /// fixed holding (its floor all it holds, the top priority), until its holder marks it elastic again. The
    /// next settle shares the gap among the elastic leases left (Fable on #6287 at d8fbe6bc5c).
    pub fn refused(&mut self, lease_id: &str) -> Result<(), LeaseError> {
        let held = self.leases.get_mut(lease_id).ok_or_else(|| LeaseError::MissingLease { lease_id: lease_id.to_owned() })?;
        held.shrink_issued += 1; // fixed now: a shrink asked before no longer stands
        let held = &self.leases[lease_id];
        let (ask, kind, bytes) = (held.ask(), held.meta.kind, self.held_bytes(held));
        self.core.apply(&Act::Elastic { ask, place: kind, floor: Bytes(bytes), want: Bytes(bytes), priority: u8::MAX });
        self.tell();
        Ok(())
    }

    /// The resizes the law has asked of this authority's leases since last collected: shrinks into `shrinks`,
    /// offers of room into `grows` (both cleared first). A target below what the lease holds is a shrink; one at
    /// what it holds is an offer the core has already charged. Said once: the core marks an entry only when its
    /// target changes.
    pub fn resizes_due(&mut self, shrinks: &mut Vec<ShrinkDue>, grows: &mut Vec<GrowDue>) {
        shrinks.clear();
        grows.clear();
        let mut changed: Vec<(Owner, Asks<ResourceKind, Bytes>)> = Vec::new();
        self.core.changed(&mut changed);
        for (owner, Asks(entries)) in changed {
            for (seq, status) in entries {
                let Status::Resize { place, to } = status else { continue };
                let Some((lease_id, held)) = self.leases.by_ask(continuum_sage::place::AskId { owner, seq }) else { continue };
                let holds = self.held_bytes(held);
                if to.0 < holds {
                    let (lease_id, ask) = (lease_id.clone(), held.ask());
                    let Some(held) = self.leases.get_mut(&lease_id) else { continue };
                    held.shrink_issued += 1;
                    shrinks.push(ShrinkDue { ask, lease_id, kind: place, held: holds, to: to.0, issue: held.shrink_issued });
                } else {
                    if let Some(view) = held.view.as_ref() {
                        view.bytes.store(holds, Ordering::Release); // the offer is charged: its view says so
                    }
                    grows.push(GrowDue { ask: held.ask(), lease_id: lease_id.clone(), kind: place, to: to.0 });
                }
            }
        }
    }
}

impl ResourceLeaseLedger {
    /// Give waiting `ask` a priority (higher outranks): from now on its shortfall may ask elastic leases of a
    /// lower priority to give back.
    pub fn prioritize(&mut self, ask: continuum_sage::place::AskId, priority: u8) {
        self.core.apply(&Act::Prioritize { ask, priority });
        self.tell();
    }
}

impl ResourceLeaseLedger {
    /// The core entry of `lease_id`, while it is held.
    pub fn ask_of(&self, lease_id: &str) -> Option<continuum_sage::place::AskId> {
        self.leases.get(lease_id).map(|held| held.ask())
    }

    /// Whether `ask` is still a held lease.
    pub fn holds_ask(&self, ask: continuum_sage::place::AskId) -> bool {
        self.leases.by_ask(ask).is_some()
    }
}
