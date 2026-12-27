//! A submission that owns everything its kernels touch, so nobody waits on the device.
//!
//! `Device::run` borrows a submission's regions until the device's work has completed: the caller stands there
//! for all of it. A device that [`Queues`] is handed everything a submission touches instead, owned, and tells a
//! [`Lands`] when it reports the work's final status. What is owned is the pass's to say (the fit's is its
//! `Submission`: the source it reads, a [`Hold`]; its plan and scratch; and the device's `Permit` it writes).
//!
//! The rule, which the types keep:
//! - between a commit and its landing nothing a kernel reads or writes is reachable by anyone but the submission:
//!   no call returns the hold, the plan or the permit earlier, and dropping or cancelling the caller's side
//!   releases none of them;
//! - one submission has exactly one disposition: refused before any device work (everything comes back to the
//!   caller), or landed once, with what the device said;
//! - a device that never reports keeps the submission: its memory stays held, never freed under a kernel;
//! - the destination's owner decides what a landing means: it fences by the permit's own generation and discards
//!   a landing that is no longer its newest.
//!
//! A landing is a sink, not a future: it runs on a thread of the device's and should only hand the submission to
//! its owner (publish it on that owner's bus).

use crate::{Device, Ran, Refused, Scope, Step, View};

/// A source frame kept for as long as a device reads it.
///
/// # Safety
/// [`Hold::view`] names the same bytes at every call while the hold lives, wherever the hold is moved, and nobody
/// writes them until it is dropped.
pub unsafe trait Hold: Send + 'static {
    fn view(&self) -> View<'_>;
}

/// What a committed submission is told when the device reports its work's final status.
pub trait Lands: Send + 'static {
    fn land(self, ran: Result<Ran, Refused>);
}

/// A device that takes a submission and reports its completion, so no caller waits for it.
pub trait Queues: Device + 'static {
    /// The owned form of a lent range: its owner's memory (an engine's graph input, a cache's row), given to one
    /// submission and handed back at its landing.
    type Permit: Send + 'static;

    /// The range `permit` lends, borrowed only to encode a submission.
    fn lend(permit: &mut Self::Permit) -> Self::Lent<'_>;

    /// Encode `steps` over `scope` as one submission and commit it. `landed` is told once, when the device
    /// reports the work's final status. Refused before any device work: `landed` comes back, untold.
    ///
    /// # Safety
    /// Everything `scope` borrows stays where it is, read by nobody who is not shared with and written by nobody
    /// else, until `landed` is told.
    unsafe fn commit<L: Lands>(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>], landed: L) -> Result<(), (Refused, L)>;
}
