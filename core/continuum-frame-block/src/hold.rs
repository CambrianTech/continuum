//! A held frame as a queued pass takes it: the lease itself is what keeps the frame's range mapped and unwritten
//! until the device's work on it has landed (`continuum_pass::Kept`). No bytes move and nothing is bound twice: the
//! pass reads the planes where the producer wrote them.

use continuum_frame::{PlaneSpan, Region, SurfaceDesc};
use continuum_host::mapped_region::Mapping;
use continuum_pass::Kept;
use continuum_pass::fit::{FitRefused, Framed, Plane};
use std::num::NonZeroU32;

use crate::Lease;

/// Why a lease could not be handed to a pass.
#[derive(Debug, thiserror::Error)]
pub enum Unheld {
    /// Its planes do not lie inside the block's mapping (see [`Lease::binding`]).
    #[error("the frame's planes do not lie inside its block's mapping")]
    Unbound,
    #[error(transparent)]
    Refused(#[from] continuum_pass::Refused),
    #[error(transparent)]
    Fit(#[from] FitRefused),
}

/// `part` of a frame whose planes lie at `spans` of a mapping, as a fit reads them in the range that starts at `start`.
pub(crate) fn framed(desc: &SurfaceDesc, spans: &[PlaneSpan], start: u64, part: Region) -> Result<Framed, Unheld> {
    let mut planes = [Plane { offset: 0, stride: NonZeroU32::MIN }; 3];
    let given = planes.get_mut(..spans.len()).ok_or(Unheld::Unbound)?;
    for (plane, span) in given.iter_mut().zip(spans) {
        let offset = span.offset.checked_sub(start).ok_or(Unheld::Unbound)?;
        plane.offset = u32::try_from(offset).map_err(|_| Unheld::Unbound)?;
        plane.stride = NonZeroU32::new(span.stride).ok_or(Unheld::Unbound)?;
    }
    Ok(Framed::of(desc, given, part)?)
}

impl<M: Mapping + 'static> Lease<M> {
    /// The fit indexes the leased range, not the base of the mapping. A
    /// camera moving between slots keeps the very same fitting geometry.
    pub fn for_fit(self, part: Region) -> Result<(Kept<Self>, Framed), Unheld> {
        self.keep_with(|lease, start| {
            let frame = lease.frame();
            framed(&frame.desc, frame.planes.spans(), start, part)
        })
    }

    /// This frame for a queued pass: the one range of the block's mapping its planes occupy, kept by this lease.
    /// The slot is given back when the pass has landed and every other clone of the lease is gone, never before.
    /// A refusal drops this clone of the lease, as any other drop of it does.
    pub fn hold(self) -> Result<Kept<Self>, Unheld> {
        self.keep_with(|_, _| Ok(())).map(|(kept, ())| kept)
    }

    fn keep_with<T>(self, describe: impl FnOnce(&Self, u64) -> Result<T, Unheld>) -> Result<(Kept<Self>, T), Unheld> {
        let held = match self.binding() {
            Some(binding) => binding.held,
            None => return Err(Unheld::Unbound),
        };
        let description = describe(&self, u64::try_from(held.start).map_err(|_| Unheld::Unbound)?)?;
        // SAFETY: a lease holds its block (the mapping lives while the lease does, wherever the lease is moved:
        // `Mapping`'s own contract), and the producer writes a slot only after its release, which the last drop of
        // the lease sends (`Held::drop`): for the keeper's life nobody writes the range it holds.
        Ok((unsafe { Kept::addressed(self, held) }?, description))
    }
}
