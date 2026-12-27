//! A held frame as a queued pass takes it: the lease itself is what keeps the frame's range mapped and unwritten
//! until the device's work on it has landed (`continuum_pass::Kept`). No bytes move and nothing is bound twice: the
//! pass reads the planes where the producer wrote them.

use continuum_host::mapped_region::Mapping;
use continuum_pass::Kept;

use crate::Lease;

/// Why a lease could not be handed to a pass.
#[derive(Debug, thiserror::Error)]
pub enum Unheld {
    /// Its planes do not lie inside the block's mapping (see [`Lease::binding`]).
    #[error("the frame's planes do not lie inside its block's mapping")]
    Unbound,
    #[error(transparent)]
    Refused(#[from] continuum_pass::Refused),
}

impl<M: Mapping + 'static> Lease<M> {
    /// This frame for a queued pass: the one range of the block's mapping its planes occupy, kept by this lease.
    /// The slot is given back when the pass has landed and every other clone of the lease is gone, never before.
    /// A refusal drops this clone of the lease, as any other drop of it does.
    pub fn hold(self) -> Result<Kept<Self>, Unheld> {
        let (base, mapped_len, held) = match self.binding() {
            Some(binding) => (binding.base, binding.mapped_len, binding.held),
            None => return Err(Unheld::Unbound),
        };
        // SAFETY: a lease holds its block (the mapping lives while the lease does, wherever the lease is moved:
        // `Mapping`'s own contract), and the producer writes a slot only after its release, which the last drop of
        // the lease sends (`Held::drop`): for the keeper's life nobody writes the range it holds.
        Ok(unsafe { Kept::new(self, base, mapped_len, held) }?)
    }
}
