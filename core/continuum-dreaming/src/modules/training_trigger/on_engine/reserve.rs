//! What a bucket short of memory waits on, and the reserve its granted ask becomes: held off until the
//! authority grants the whole seat, carved stage by stage by the seat ([`super::OnEngine`]), and given back
//! when the seat is seated or let go.

use std::sync::{Arc, Weak};

use super::super::BucketKey;
use super::OnEngine;
use crate::inference::learning::{leased, LearnPort, MemoryRow};
use crate::resources::{Ask, AskTicket, Free, ResourceKind};

/// Why a bucket is not seated again on the next pass.
pub(super) enum HeldOff {
    /// The engine measured more than the whole governed device holds: a defect in the measurement,
    /// never memory to wait for. Seated again only on another node engine (the 5090, 2026-11-24: a
    /// fresh shadow measured at 428,581,700,665,600 VRAM bytes was measured again on every wake).
    Defect { engine: Weak<dyn LearnPort> },
    /// Short of memory: the whole seat was asked of the authority, and the bucket is held until the
    /// ask is granted. The grant becomes the bucket's reserve, and its seat's stages are carved from it
    /// with no second ask (Codex's contract, 2026-11-26). Dropping the hold withdraws the ask.
    Asked { ticket: AskTicket, kind: ResourceKind, needed: u64 },
}

/// What the authority refused: `needed` bytes of `kind`, of the `capacity` it governs of that kind
/// (`None` when it governs none).
pub(super) struct Short {
    pub(super) kind: ResourceKind,
    pub(super) needed: u64,
    pub(super) capacity: Option<u64>,
}

impl OnEngine {
    /// Whether `key` is still held off on `port`: a defect while the same engine serves, an ask until it
    /// is granted. A granted ask becomes the bucket's reserve and the hold is dropped.
    pub(super) fn holds(&self, key: &BucketKey, port: &Arc<dyn LearnPort>) -> bool {
        let mut held = self.held_off.lock();
        let still = match held.get_mut(key) {
            None => return false,
            Some(HeldOff::Defect { engine }) => std::ptr::addr_eq(engine.as_ptr(), Arc::as_ptr(port)),
            Some(HeldOff::Asked { ticket, .. }) => !self.reserve_granted(key, ticket),
        };
        if !still {
            held.remove(key);
        }
        still
    }

    /// Take `ticket`'s grant into `key`'s reserve, if it was granted.
    pub(super) fn reserve_granted(&self, key: &BucketKey, ticket: &mut AskTicket) -> bool {
        let Some(granted) = ticket.granted() else { return false };
        let key = key.clone();
        self.reserves.lock().entry(key).or_default().push(granted);
        true
    }

    /// Whether any bucket waits for memory.
    pub(super) fn waits_for_memory(&self) -> bool {
        self.held_off.lock().values().any(|hold| matches!(hold, HeldOff::Asked { .. }))
    }

    /// A bucket other than `key` whose ask the release of `held` would cover with what is `free` now:
    /// what a seat past its tenure yields to (Cormac on b670dcf1d8: yielding to an ask the release cannot
    /// cover frees the device for no one, and the seat seats again).
    pub(super) fn covered_waiter(&self, key: &BucketKey, held: &[MemoryRow], free: &Free) -> Option<(BucketKey, ResourceKind, u64)> {
        self.held_off.lock().iter().find_map(|(waiting, hold)| match hold {
            HeldOff::Asked { kind, needed, .. } if waiting != key => {
                let freed = leased(held, *kind)?;
                let covers = free.kind(*kind).is_some_and(|now| now.available.saturating_add(freed) >= *needed);
                covers.then(|| (waiting.clone(), *kind, *needed))
            }
            HeldOff::Asked { .. } | HeldOff::Defect { .. } => None,
        })
    }

    /// The buckets whose asks were granted and that hold no seat, their grants taken into their reserves
    /// and their holds dropped: what a release wakes. A bucket whose seat is still being let go is left
    /// to its Released ([`Self::covered`]).
    pub(super) fn freed(&self) -> Vec<BucketKey> {
        let seats = self.seats.lock();
        let mut held = self.held_off.lock();
        let mut ready = Vec::new();
        for (key, hold) in held.iter_mut() {
            if seats.values().any(|seat| seat.key == *key) {
                continue;
            }
            if let HeldOff::Asked { ticket, .. } = hold {
                if self.reserve_granted(key, ticket) {
                    ready.push(key.clone());
                }
            }
        }
        for key in &ready {
            held.remove(key);
        }
        ready
    }

    /// Whether `key`, its seat just let go, had its ask granted (the grant taken into its reserve and
    /// the hold dropped). A release said while that seat was still being let go woke nothing for it, so
    /// its Released seats it again.
    pub(super) fn covered(&self, key: &BucketKey) -> bool {
        let mut held = self.held_off.lock();
        let covered = match held.get_mut(key) {
            Some(HeldOff::Asked { ticket, .. }) => self.reserve_granted(key, ticket),
            _ => false,
        };
        if covered {
            held.remove(key);
        }
        covered
    }

    /// `key`'s reserve is spent or no longer wanted (its seat is seated, or let go): what is left of it
    /// goes back to the authority.
    pub(super) fn release_reserve(&self, key: &BucketKey) {
        self.reserves.lock().remove(key);
    }

    /// Hold `key` off after the authority refused `needed` bytes of `kind` for `rows`: a defect past the
    /// whole governed device, otherwise an ask for that much, which waits until it is granted (granted at
    /// once, it is the bucket's reserve and nothing is held).
    pub(super) fn hold_off(&self, key: &BucketKey, port: &Arc<dyn LearnPort>, wait: Short, ask: impl FnOnce(ResourceKind, u64) -> Result<Ask, crate::resources::LeaseError>) {
        let Short { kind, needed, capacity } = wait;
        let defect = |why: &str| {
            continuum_base::probe!(class = "training.on_engine.measure_defect", persona = %key.persona_id, kind = ?kind, needed, capacity = ?capacity, why = why,
                "the engine measured more than the whole governed device holds: a measurement defect, not a wait; this bucket is not seated again on this engine");
            HeldOff::Defect { engine: Arc::downgrade(port) }
        };
        let held = match capacity {
            Some(capacity) if needed > capacity => defect("past the governed capacity"),
            _ => match ask(kind, needed) {
                Ok(Ask::Granted(granted)) => {
                    let key = key.clone();
                    self.reserves.lock().entry(key).or_default().push(granted);
                    return;
                }
                Ok(Ask::Waiting { ticket, short }) => {
                    continuum_base::probe!(class = "training.on_engine.awaiting_memory", persona = %key.persona_id, kind = ?kind, needed, short, capacity = ?capacity,
                        "short of memory: the whole seat is asked of the authority, and this bucket waits for the grant");
                    HeldOff::Asked { ticket, kind, needed }
                }
                Err(refused) => defect(&format!("the authority refused the ask: {refused:?}")),
            },
        };
        self.held_off.lock().insert(key.clone(), held);
    }
}
