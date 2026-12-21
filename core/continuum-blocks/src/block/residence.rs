//! Where a block is right now, owned by the block (UNIFIED-PAGING.md, "Each page owns its state and its history"). A
//! request is demand; only a confirmed completion makes it usable. A transfer carries the generation that began it, so a
//! completion from an older one changes nothing and still owes its cleanup. Every caller asks this one value; none keeps
//! a snapshot of it.

/// Which transfer a demand or a completion belongs to. Each new demand on a block not already wanted gets the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation(u64);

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

/// A completion of an older generation than the block's: it changes no state, and the bytes it moved are still the
/// caller's to clean up, once. Not `Clone`, so it is handled once.
#[must_use = "a stale completion still owes its physical cleanup"]
#[derive(Debug, PartialEq, Eq)]
pub struct Stale {
    pub generation: Generation,
}

/// A transition asked of a block in a state that does not allow it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Refused {
    #[error("only a requested block begins arriving; it is {0:?}")]
    NotRequested(Residence),
    #[error("only a resident block is released; it is {0:?}")]
    NotResident(Residence),
}

/// What a completed release left.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// Gone, and nobody wants it.
    Released,
    /// Gone, and wanted again while it left: requested anew.
    Requested(Generation),
}

/// A block's residence and the generation counter that names its transfers, changed only by the transitions below.
#[derive(Debug, Default)]
pub(super) struct Residency {
    now: Residence,
    issued: u64,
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

    /// The pager claimed its room and started the transfer in.
    pub(super) fn arriving(&mut self, generation: Generation) -> Result<(), Refused> {
        match self.now {
            Residence::Requested(wanted) if wanted == generation => {
                self.now = Residence::Arriving(generation);
                Ok(())
            }
            other => Err(Refused::NotRequested(other)),
        }
    }

    /// A transfer in completed.
    pub(super) fn arrived(&mut self, generation: Generation) -> Result<(), Stale> {
        match self.now {
            Residence::Arriving(moving) if moving == generation => {
                self.now = Residence::Resident;
                Ok(())
            }
            _ => Err(Stale { generation }),
        }
    }

    /// The pager started a release.
    pub(super) fn releasing(&mut self) -> Result<Generation, Refused> {
        match self.now {
            Residence::Resident => {
                let generation = self.next();
                self.now = Residence::Releasing { generation, wanted: false };
                Ok(generation)
            }
            other => Err(Refused::NotResident(other)),
        }
    }

    /// A release completed: the bytes are gone from the tier.
    pub(super) fn released(&mut self, generation: Generation) -> Result<Gone, Stale> {
        match self.now {
            Residence::Releasing { generation: leaving, wanted } if leaving == generation => Ok(if wanted {
                let again = self.next();
                self.now = Residence::Requested(again);
                Gone::Requested(again)
            } else {
                self.now = Residence::Released;
                Gone::Released
            }),
            _ => Err(Stale { generation }),
        }
    }

    /// The device refused to let it go: it stayed resident, and any demand that came meanwhile is met.
    pub(super) fn kept(&mut self, generation: Generation) -> Result<(), Stale> {
        match self.now {
            Residence::Releasing { generation: leaving, .. } if leaving == generation => {
                self.now = Residence::Resident;
                Ok(())
            }
            _ => Err(Stale { generation }),
        }
    }

    /// A transfer in failed: nothing arrived, so the demand stands as a new request.
    pub(super) fn failed(&mut self, generation: Generation) -> Result<Generation, Stale> {
        match self.now {
            Residence::Arriving(moving) if moving == generation => {
                let again = self.next();
                self.now = Residence::Requested(again);
                Ok(again)
            }
            _ => Err(Stale { generation }),
        }
    }
}

#[cfg(test)]
mod tests;
