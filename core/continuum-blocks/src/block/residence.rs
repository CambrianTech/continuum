//! Where a block is right now, owned by the block (UNIFIED-PAGING.md, "Each page owns its state and its history"). A
//! request is demand; only a confirmed completion makes it usable. Every transfer is a token the block issued: bound to
//! that block instance and to its direction by type, and consumed by its completion, so a completion can reach no other
//! block (another page, or this one recreated after a restart), go the wrong way, or land twice. Every caller asks this
//! one value; none keeps a snapshot of it.

use std::sync::atomic::{AtomicU64, Ordering};

/// Which demand a transfer serves, counted per block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation(u64);

/// One block instance in this process: no two blocks, and no block recreated after another dropped, share one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instance(u64);

static INSTANCES: AtomicU64 = AtomicU64::new(0);

impl Instance {
    fn next() -> Self {
        Self(INSTANCES.fetch_add(1, Ordering::Relaxed))
    }
}

/// A block's residency in its tier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Residence {
    /// No row reached it: it has no bytes.
    #[default]
    Unreached,
    /// Wanted, nothing moving yet; not charged to the room.
    Requested(Generation),
    /// A transfer in is moving; charged once.
    Arriving(Generation),
    /// Confirmed in: usable.
    Resident,
    /// A transfer out is moving; charged until confirmed gone. `wanted`: demand came while it left.
    Releasing { generation: Generation, wanted: bool },
    /// Confirmed gone from the tier.
    Released,
}

impl Residence {
    /// Whether its bytes count against the tier's room now.
    pub fn charged(self) -> bool {
        matches!(self, Self::Arriving(_) | Self::Resident | Self::Releasing { .. })
    }

    /// Whether a step may read it.
    pub fn usable(self) -> bool {
        self == Self::Resident
    }
}

/// What a demand did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Demanded {
    /// Already usable: nothing to move.
    Resident,
    /// A new generation is wanted; the pager hears it and makes room.
    Requested(Generation),
    /// Joined a generation already wanted or moving: no second transfer.
    Joined(Generation),
    /// It is leaving: the demand is kept and re-requests once the release completes.
    Renewed(Generation),
}

/// A transfer in that a block issued: completed once, by [`super::Paging::arrived`] or [`super::Paging::failed`].
///
/// A completion consumes it, so a duplicate callback does not compile (Codex on 3e179e7070):
///
/// ```compile_fail
/// # use continuum_blocks::{Paging, Transferred};
/// fn twice(p: &Paging, m: Transferred) {
///     let _ = p.demand();
///     let Ok(t) = p.arriving() else { return };
///     let _ = p.arrived(t, m);
///     let _ = p.arrived(t, m);
/// }
/// ```
///
/// and a release's token cannot complete an arrival:
///
/// ```compile_fail
/// # use continuum_blocks::{Paging, Transferred};
/// fn wrong_way(p: &Paging, m: Transferred) {
///     let Ok(t) = p.releasing() else { return };
///     let _ = p.arrived(t, m);
/// }
/// ```
#[must_use = "a transfer in is completed by its arrival or its failure"]
#[derive(Debug, PartialEq, Eq)]
pub struct Arrival {
    of: Instance,
    generation: Generation,
}

/// A transfer out that a block issued: completed once, by [`super::Paging::released`] or [`super::Paging::kept`].
#[must_use = "a transfer out is completed by its release or the device's refusal"]
#[derive(Debug, PartialEq, Eq)]
pub struct Release {
    of: Instance,
    generation: Generation,
}

impl Arrival {
    pub fn generation(&self) -> Generation {
        self.generation
    }
}

impl Release {
    pub fn generation(&self) -> Generation {
        self.generation
    }
}

/// A transfer asked of a block in a state that does not allow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("only a requested block begins arriving; it is {0:?}")]
    NotRequested(Residence),
    #[error("only a resident block is released; it is {0:?}")]
    NotResident(Residence),
}

/// A completion handed to a block that did not issue it: nothing changed, and the token is returned to be completed on
/// the block that did.
#[must_use = "the transfer is still owed to the block that issued it"]
#[derive(Debug, PartialEq, Eq)]
pub struct Foreign<T>(pub T);

/// What a completed release left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// Gone, and nobody wants it.
    Released,
    /// Gone, and wanted again while it left: requested anew.
    Requested(Generation),
}

/// A block's residence, the counter that names its demands, and the instance its tokens are bound to, changed only by
/// the transitions below.
#[derive(Debug)]
pub(super) struct Residency {
    instance: Instance,
    now: Residence,
    issued: u64,
}

impl Default for Residency {
    fn default() -> Self {
        Self { instance: Instance::next(), now: Residence::Unreached, issued: 0 }
    }
}

impl Residency {
    pub(super) fn now(&self) -> Residence {
        self.now
    }

    fn next(&mut self) -> Generation {
        self.issued += 1;
        Generation(self.issued)
    }

    /// Something will read it.
    pub(super) fn demand(&mut self) -> Demanded {
        match self.now {
            Residence::Resident => Demanded::Resident,
            Residence::Unreached | Residence::Released => {
                let generation = self.next();
                self.now = Residence::Requested(generation);
                Demanded::Requested(generation)
            }
            Residence::Requested(generation) | Residence::Arriving(generation) => Demanded::Joined(generation),
            Residence::Releasing { generation, .. } => {
                self.now = Residence::Releasing { generation, wanted: true };
                Demanded::Renewed(generation)
            }
        }
    }

    /// The pager claimed its room and starts the transfer in.
    pub(super) fn arriving(&mut self) -> Result<Arrival, Refused> {
        match self.now {
            Residence::Requested(generation) => {
                self.now = Residence::Arriving(generation);
                Ok(Arrival { of: self.instance, generation })
            }
            other => Err(Refused::NotRequested(other)),
        }
    }

    /// A transfer in completed: usable now.
    pub(super) fn arrived(&mut self, t: Arrival) -> Result<(), Foreign<Arrival>> {
        if t.of != self.instance {
            return Err(Foreign(t));
        }
        self.now = Residence::Resident; // its own token: it was Arriving(t.generation), and only this token ends that
        Ok(())
    }

    /// A transfer in failed: nothing arrived, so the demand stands as a new request.
    pub(super) fn failed(&mut self, t: Arrival) -> Result<Generation, Foreign<Arrival>> {
        if t.of != self.instance {
            return Err(Foreign(t));
        }
        let again = self.next();
        self.now = Residence::Requested(again);
        Ok(again)
    }

    /// The pager starts a release.
    pub(super) fn releasing(&mut self) -> Result<Release, Refused> {
        match self.now {
            Residence::Resident => {
                let generation = self.next();
                self.now = Residence::Releasing { generation, wanted: false };
                Ok(Release { of: self.instance, generation })
            }
            other => Err(Refused::NotResident(other)),
        }
    }

    /// A release completed: the bytes are gone from the tier.
    pub(super) fn released(&mut self, t: Release) -> Result<Gone, Foreign<Release>> {
        if t.of != self.instance {
            return Err(Foreign(t));
        }
        let wanted = matches!(self.now, Residence::Releasing { wanted: true, .. });
        Ok(if wanted {
            let again = self.next();
            self.now = Residence::Requested(again);
            Gone::Requested(again)
        } else {
            self.now = Residence::Released;
            Gone::Released
        })
    }

    /// The device refused to let it go: it stayed resident, and any demand that came meanwhile is met.
    pub(super) fn kept(&mut self, t: Release) -> Result<(), Foreign<Release>> {
        if t.of != self.instance {
            return Err(Foreign(t));
        }
        self.now = Residence::Resident;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
