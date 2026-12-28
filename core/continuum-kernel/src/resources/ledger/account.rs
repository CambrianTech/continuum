//! Each physical place's account (ONE-FRAME-ONE-MEMORY.md step 1, part 3; card a8df4e33): what the place
//! holds in all, what THIS process holds of it, what the core places, and per holder what it declares
//! against what the core places for it. The gate number is `unowned`: bytes this process holds that no
//! placed claim covers, which falls at every step of the cutover to zero at step 7.
//!
//! Every number comes from one accepted sample of the place (Codex: one sample epoch per place) and is
//! signed, so a discrepancy either way is visible; a term that was not measured is `None`, never 0.

use super::super::lease::ResourceKind;
use super::super::observed::{Observed, Reading};
use super::ResourceLeaseLedger;

/// One physical place's account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaceAccount {
    /// The physical pool: a kind backed by another (VRAM on unified memory) is counted here, on its backing.
    pub place: ResourceKind,
    /// When the probe behind `physical` and `ours` began; `None` when no sample has been accepted.
    pub observed: Option<Observed>,
    /// Everything resident on the place, every process.
    pub physical: Reading,
    /// What THIS process holds of it, in the same probe tick: its footprint, mapped files excluded.
    pub ours: Reading,
    /// What this process holds of the files it maps, from its own walk (`resources/mapped`, its own instant).
    /// Host memory's only: `None` on a place no file is mapped into (a discrete device, a disk).
    pub mapped: Option<Reading>,
    /// What the core places on it, across every kind it backs.
    pub placed: u64,
    /// What other processes hold: `physical - held`, or the contradiction named when this process reads
    /// more than the whole place in one tick (Fable on the design: never a subtraction that hides it).
    pub external: External,
    /// `held - placed`: what this process holds that no placed claim covers (negative: placed bytes not yet
    /// landed). `None` when `held` was not measured.
    pub unowned: Option<i64>,
    /// Per holder, what it declares against what the core places for it.
    pub holders: Vec<HolderAccount>,
}

/// What other processes hold of a place, from one probe tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum External {
    /// `physical - held`.
    Measured(u64),
    /// This process read more than the whole place in the same tick: the two probes disagree, by this much.
    OursExceedsPhysical { by: u64 },
    /// `physical` or `held` was not measured.
    Unavailable,
}

/// One holder on one place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolderAccount {
    pub consumer_id: String,
    /// What the core places for it.
    pub placed: u64,
    /// What it last declared it holds and when that read began; `None` when it has never been read (a holder
    /// leased before its first poll), never a measured zero (Codex on #6322 at d44d4ccb9).
    pub measured: Option<HolderReading>,
    /// `measured - placed`, only from a known measurement.
    pub drift: Option<i64>,
}

/// A holder's last successful footprint read. A read missed since (a quarantined consumer, a panicking
/// footprint) keeps this instant, so the reading's age advances and is never re-dated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HolderReading {
    pub bytes: u64,
    pub read_at: Observed,
}

impl ResourceLeaseLedger {
    /// One account per physical place, in place order; a backed kind is counted once, on its backing.
    pub fn accounts(&self) -> Vec<PlaceAccount> {
        self.kinds().into_iter().filter(|kind| !self.backing.contains_key(kind)).map(|place| self.account(place)).collect()
    }

    fn account(&self, place: ResourceKind) -> PlaceAccount {
        let kinds: Vec<ResourceKind> = self.kinds().into_iter().filter(|kind| self.pool_of(*kind) == place).collect();
        let observed = self.sampled.get(&place).copied();
        let physical = match observed {
            Some(_) => Reading::Measured(self.physical_used(place)),
            None => Reading::Unavailable,
        };
        let ours = self.ours(place);
        // files are mapped into host memory: its account carries them, measured or not yet
        let mapped = (place == ResourceKind::Ram).then(|| self.mapped().map_or(Reading::Unavailable, |walk| Reading::Measured(walk.resident)));
        let held = held(ours, mapped);
        let placed = kinds.iter().map(|kind| self.granted(*kind)).fold(0u64, u64::saturating_add);
        let external = match (physical, held) {
            (Reading::Measured(physical), Reading::Measured(held)) if held > physical => External::OursExceedsPhysical { by: held - physical },
            (Reading::Measured(physical), Reading::Measured(held)) => External::Measured(physical - held),
            _ => External::Unavailable,
        };
        let unowned = match held {
            Reading::Measured(held) => Some(signed(held) - signed(placed)),
            Reading::Unavailable => None,
        };
        PlaceAccount { place, observed, physical, ours, mapped, placed, external, unowned, holders: self.holders_on(&kinds) }
    }

    /// The kind whose physical bytes `kind` draws on: its backing (unified memory: VRAM on RAM), else itself.
    pub fn pool_of(&self, kind: ResourceKind) -> ResourceKind {
        self.backing.get(&kind).copied().unwrap_or(kind) // unwrap_or: a kind with no backing is its own place
    }

    /// Every holder that the core places for or that declared bytes on any of `kinds`, by id.
    fn holders_on(&self, kinds: &[ResourceKind]) -> Vec<HolderAccount> {
        let mut ids: std::collections::BTreeSet<&str> = self
            .leases
            .values()
            .filter(|held| kinds.contains(&held.meta.kind))
            .map(|held| held.meta.consumer_id.as_str())
            .collect();
        ids.extend(self.measured.iter().filter(|(_, read)| read.footprints.iter().any(|f| kinds.contains(&f.kind))).map(|(id, _)| id.as_str()));
        ids.into_iter()
            .map(|id| {
                let placed = kinds.iter().map(|kind| self.granted_to(id, *kind)).fold(0u64, u64::saturating_add);
                let measured = self.measured_at(id).map(|read_at| HolderReading {
                    bytes: kinds.iter().map(|kind| self.measured_by(id, *kind)).fold(0u64, u64::saturating_add),
                    read_at,
                });
                let drift = measured.map(|reading| signed(reading.bytes) - signed(placed));
                HolderAccount { consumer_id: id.to_owned(), placed, measured, drift }
            })
            .collect()
    }
}

/// What makes a change in an account an event for its probe: who holds, what was measured, whether the
/// two probes contradict, which side of zero `unowned` sits, and its magnitude against the last REPORTED one.
/// A steady account is one probe, not one a tick (the 1/sec flood of 8,976 identical drift lines,
/// 2026-07-14), and no byte constant decides it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountShape {
    /// Each holder and whether its footprint has been read: a holder becoming read is an event.
    holders: Vec<(String, HolderState)>,
    measured: Measured,
    unowned_sign: i8,
    unowned_abs: u64,
}

/// Which of a place's two probes were read in its accepted tick, and whether they agree: exactly the
/// combinations that occur.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Measured {
    #[default]
    Neither,
    PhysicalOnly,
    OursOnly,
    Both,
    /// Both read, and this process read more than the whole place.
    Contradicted,
}

/// Whether a holder's footprint has been read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HolderState {
    Read,
    Unread,
}

impl AccountShape {
    /// Whether this shape is an event against `reported`, the last one reported: any structural change, or
    /// |unowned| at least doubled or halved since then. A full octave from the reported value, so a value
    /// jittering at a power of two is silent (Fable on the design: hysteresis, never a band edge).
    pub fn moved_from(&self, reported: &AccountShape) -> bool {
        let same_structure = self.holders == reported.holders
            && self.measured == reported.measured
            && self.unowned_sign == reported.unowned_sign;
        if !same_structure {
            return true;
        }
        match (self.unowned_abs, reported.unowned_abs) {
            // a zero on either side is carried by the sign, already compared above
            (0, _) | (_, 0) => false,
            (now, then) => now >= then.saturating_mul(2) || now.saturating_mul(2) <= then,
        }
    }
}

impl PlaceAccount {
    /// This account's shape (see [`AccountShape`]).
    pub fn shape(&self) -> AccountShape {
        let unowned = self.unowned.unwrap_or(0); // unwrap_or: an unmeasured unowned is carried by `measured`, not by a value
        let measured = match (self.physical, held(self.ours, self.mapped), self.external) {
            (_, _, External::OursExceedsPhysical { .. }) => Measured::Contradicted,
            (Reading::Measured(_), Reading::Measured(_), _) => Measured::Both,
            (Reading::Measured(_), Reading::Unavailable, _) => Measured::PhysicalOnly,
            (Reading::Unavailable, Reading::Measured(_), _) => Measured::OursOnly,
            (Reading::Unavailable, Reading::Unavailable, _) => Measured::Neither,
        };
        let state = |holder: &HolderAccount| if holder.measured.is_some() { HolderState::Read } else { HolderState::Unread };
        AccountShape {
            holders: self.holders.iter().map(|holder| (holder.consumer_id.clone(), state(holder))).collect(),
            measured,
            unowned_sign: unowned.signum() as i8,
            unowned_abs: unowned.unsigned_abs(),
        }
    }
}

/// Everything this process holds of a place: its footprint plus its mapped files' resident pages where files
/// map into it. Unmeasured when either term is: a partial sum would read as a smaller holding, not an unknown one.
fn held(ours: Reading, mapped: Option<Reading>) -> Reading {
    match (ours, mapped) {
        (Reading::Measured(ours), None) => Reading::Measured(ours),
        (Reading::Measured(ours), Some(Reading::Measured(mapped))) => Reading::Measured(ours.saturating_add(mapped)),
        _ => Reading::Unavailable,
    }
}

/// Bytes as a signed count: a place's bytes are far below i64::MAX, so this never saturates on real hardware.
fn signed(bytes: u64) -> i64 {
    i64::try_from(bytes).unwrap_or(i64::MAX) // unwrap_or: 8 EiB of one place is not a reading any device gives
}
