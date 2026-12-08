//! Delivering the law's shrink asks to the holders of the authority's elastic leases (UNIFIED-PAGING.md
//! "Room by priority", step 3 part 6). A holder registers with the lease it may give back from; after each
//! tick the daemon collects the asks due under the governor lock, releases it, and asks each holder once.
//! A holder answers at once and never waits, with the reclaim outcome every consumer answers (one shrink
//! path, Codex): Released or Partial with the bytes freed now (applied as the lease's shrink), Deferred while
//! its fence runs (it completes through that same lease's own shrink or release, so a late or repeated answer
//! has nothing left to settle), or Refused: the lease keeps all it holds, declared fixed until its holder marks it
//! elastic again, and the next settle asks the elastic leases left for the whole gap.
//!
//! And the other way (Joel, 2026-12-07: "Systems that only reduce usually trend to smallest"): room no wait needs
//! is offered to the holder toward its declared want, already charged to its lease. It answers at once with what
//! it holds now; what it did not take goes back as a shrink, and its want is lowered to what it took, so the same
//! room is not offered again until the holder declares more (measured better, by its own judgment).

use std::sync::Arc;

use super::super::consumer::{ReclaimOutcome, ReclaimStatus};
use super::super::ledger::{Completed, Elastic, GrowDue, ShrinkDue};
use super::super::lease::LeaseError;
use super::{LeaseGuard, ResourceDaemon};

/// The holder of an elastic lease: asked to give back or offered room, answering each at once. Both are required:
/// a holder that can be shrunk can be grown back (SAGE's `Resident`, on the authority's leases).
pub trait Holder: Send + Sync {
    fn shrink(&self, due: &ShrinkDue) -> ReclaimOutcome;
    fn grow(&self, due: &GrowDue) -> Grown;
}

/// A holder's answer to room offered: the bytes it holds now, fenced (at most what was offered).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grown {
    pub now: u64,
}

impl LeaseGuard {
    /// Complete the deferred shrink `due` this guard's holder answered, at `resident` bytes measured after its fence
    /// (one shrink path: the lease's own). Applied once under the governor lock against the ask still standing; a
    /// late or repeated completion is [`Completed::Outdated`] and changes nothing. Settled at nothing, the lease is
    /// gone and this guard releases nothing more.
    pub fn complete_shrink(&mut self, due: &ShrinkDue, resident: u64) -> Result<Completed, LeaseError> {
        if due.lease_id != self.lease_id {
            return Err(LeaseError::MissingLease { lease_id: due.lease_id.clone() });
        }
        if self.released {
            return Ok(Completed::Outdated); // settled at nothing already: a repeat has nothing left to settle
        }
        let completed = {
            let mut governor = self.daemon.governor.lock();
            let completed = governor.complete_shrink(due, resident)?;
            if completed != Completed::Outdated {
                self.daemon.publish_locked(&governor);
            }
            completed
        };
        continuum_base::probe!(class = "resources.shrink.completed", lease = %due.lease_id, kind = ?due.kind, held = due.held, to = due.to, resident, completed = ?completed,
            "a holder completed a deferred shrink after its fence");
        if completed == Completed::Released {
            self.released = true;
        }
        if completed != Completed::Outdated {
            self.daemon.deliver_resizes(); // the room freed is offered or granted, the gap asked of the rest
        }
        Ok(completed)
    }
}

impl ResourceDaemon {
    /// Mark `guard`'s lease elastic and register `holder` for it: the law may now ask it to give back.
    ///
    /// The holder is registered BEFORE the lease turns elastic, in the same governor section (governor, then
    /// holders: `deliver_resizes`' order). A wait that already outranks the lease is told Shrink at once and the
    /// core says each shrink once, so a holder registered after the section released could miss it: a tick in
    /// that gap would collect it, find no holder and drop it, and nothing would ask again (Fable and Codex on
    /// #6287 at 6083030588). Here no tick can run between the two.
    pub fn hold_elastic(&self, guard: &LeaseGuard, elastic: Elastic, holder: Arc<dyn Holder>) -> Result<(), LeaseError> {
        let mut governor = self.governor.lock();
        let ask = governor.ask_of(guard.lease_id()).ok_or_else(|| LeaseError::MissingLease { lease_id: guard.lease_id().to_owned() })?;
        self.holders.lock().insert(ask, (holder, elastic));
        if let Err(missing) = governor.make_elastic(guard.lease_id(), elastic) {
            self.holders.lock().remove(&ask); // not elastic after all: nothing may be asked of it
            return Err(missing);
        }
        self.publish_locked(&governor);
        drop(governor);
        self.deliver_resizes(); // a wait that already outranks it is asked now, or free room offered
        Ok(())
    }

    /// Ask each holder the law has asked of, once, outside the governor lock: shrinks, then offers of room. Bytes
    /// given back now shrink the lease at once; holders whose leases are gone leave the registry.
    pub(super) fn deliver_resizes(&self) {
        let (mut due, mut offered) = (Vec::new(), Vec::new());
        {
            let mut governor = self.governor.lock();
            governor.resizes_due(&mut due, &mut offered);
            self.holders.lock().retain(|ask, _| governor.holds_ask(*ask));
        }
        for ask in due {
            let Some((holder, _)) = self.holders.lock().get(&ask.ask).cloned() else {
                continuum_base::probe!(class = "resources.shrink.unheld", lease = %ask.lease_id, to = ask.to, "the law asked a lease no holder is registered for");
                continue;
            };
            let answer = holder.shrink(&ask);
            continuum_base::probe!(class = "resources.shrink.asked", lease = %ask.lease_id, kind = ?ask.kind, held = ask.held, to = ask.to, status = ?answer.status, freed = answer.freed_bytes,
                "the law asked an elastic lease to give back, and its holder answered");
            let refused = matches!(answer.status, ReclaimStatus::Refused);
            if !refused && answer.freed_bytes == 0 {
                continue; // deferred: its fence completes through the lease's own shrink or release
            }
            let mut governor = self.governor.lock();
            let applied = if refused {
                governor.refused(&ask.lease_id) // it keeps all it holds; the gap goes to the elastic leases left
            } else {
                governor.apply_reclaim_outcome(&ask.lease_id, &answer).map(|_remaining| ())
            };
            if let Err(gone) = applied {
                continuum_base::probe!(class = "resources.shrink.stale", lease = %ask.lease_id, error = ?gone, "a given-back lease was already gone");
            }
            self.publish_locked(&governor);
        }
        for offer in offered {
            let Some((holder, elastic)) = self.holders.lock().get(&offer.ask).cloned() else {
                continuum_base::probe!(class = "resources.grow.unheld", lease = %offer.lease_id, to = offer.to, "the law offered room to a lease no holder is registered for");
                continue;
            };
            let Grown { now } = holder.grow(&offer);
            let took = now.min(offer.to); // never more than offered: an over-report must not hold uncharged bytes
            continuum_base::probe!(class = "resources.grow.offered", lease = %offer.lease_id, kind = ?offer.kind, to = offer.to, took,
                "the law offered an elastic lease room no wait needs, and its holder answered");
            if took == offer.to {
                continue;
            }
            // its want is what it took, then what it did not take goes back: lowered first, so the settle the
            // give-back runs cannot offer the same room again
            let mut governor = self.governor.lock();
            let declared = Elastic { want: took.max(elastic.floor), ..elastic };
            let lowered = governor.make_elastic(&offer.lease_id, declared);
            if let Some((_, held)) = self.holders.lock().get_mut(&offer.ask) {
                *held = declared; // the registry says what the ledger was told (governor, then holders)
            }
            let returned = lowered.and_then(|()| governor.apply_reclaim_outcome(&offer.lease_id, &ReclaimOutcome::released(offer.to - took)).map(|_remaining| ()));
            if let Err(gone) = returned {
                continuum_base::probe!(class = "resources.grow.stale", lease = %offer.lease_id, error = ?gone, "an offered lease was already gone");
            }
            self.publish_locked(&governor);
        }
    }
}

#[cfg(test)]
mod tests;
