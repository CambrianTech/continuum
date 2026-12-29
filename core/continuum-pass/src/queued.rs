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

/// A range of a mapping, with what keeps it mapped and unwritten: the hold every owner of such a range is. A frame's
/// lease keeps its slot of the ring; a region keeps itself. The owner says once, where it makes this, that its keeper
/// does that; a submission then carries the keeper to its landing, and the range is let go when the keeper is.
pub struct Kept<K> {
    keeper: K,
    view: View<'static>,
    devices: Option<fn(&K) -> &crate::registration::Bindings>,
}

impl<K: Send + 'static> Kept<K> {
    /// `held` of the `mapped_len` bytes mapped at `base`, kept by `keeper`. Refused when the range is not inside
    /// the mapping.
    ///
    /// # Safety
    /// For as long as `keeper` lives, wherever it is moved, the `mapped_len` bytes at `base` stay one mapping and
    /// nobody writes `held`.
    pub unsafe fn new(keeper: K, base: std::ptr::NonNull<u8>, mapped_len: usize, held: std::ops::Range<usize>) -> Result<Self, Refused> {
        // SAFETY: the caller's promise, for the keeper's life; the view is handed out only for a borrow of this hold
        let view = unsafe { View::new(base, mapped_len, held) }?;
        Ok(Self { keeper, view, devices: None })
    }

    /// Hold a range under its opening's own registrations.
    ///
    /// # Safety
    /// The accessor must always return the same opening, including after
    /// moves. No writer may touch the range for the life of the keeper.
    pub unsafe fn addressed(
        keeper: K, held: std::ops::Range<usize>,
    ) -> Result<Self, Refused> where K: crate::OpeningOwner {
        use continuum_host::mapped_region::Mapping;
        let mapping = keeper.addressed();
        // SAFETY: owner lives through keeper and the caller holds the slot.
        let view = unsafe { View::new(mapping.base(), mapping.mapped_len(), held) }?;
        Ok(Self { keeper, view, devices: Some(|k| &k.addressed().devices) })
    }
    /// What keeps the range: read where a landing needs to know which frame it fitted.
    pub fn keeper(&self) -> &K {
        &self.keeper
    }

    /// Let go of the range and have the keeper back.
    pub fn into_keeper(self) -> K {
        self.keeper
    }
}

// SAFETY: the view names a range its keeper keeps mapped and unwritten wherever the keeper is moved (`Kept::new`),
// and the keeper is dropped only with this hold.
unsafe impl<K: Send + 'static> Hold for Kept<K> {
    fn view(&self) -> View<'_> {
        let mut view: View<'_> = self.view;
        view.devices = self.devices.map(|lookup| lookup(&self.keeper));
        view
    }
}

// SAFETY: the box is the same hold, moved once: its view names the bytes the boxed hold names, kept as it keeps them.
unsafe impl Hold for Box<dyn Hold> {
    fn view(&self) -> View<'_> {
        (**self).view()
    }
}

/// What a committed submission is told when the device reports its work's final status.
pub trait Lands: Send + 'static {
    fn land(self, ran: Result<Ran, Refused>);
}

/// A device that takes a submission and reports its completion, so no caller waits for it.
///
/// Two calls, so that what a submission owns changes hands only after nothing borrows it: [`Queues::begin`] is given
/// the scope and gives back work that borrows nothing; the scope ends; [`Queues::finish`] is given the landing. A
/// device that completed its work before `finish` was called (the CPU, a GPU faster than its caller) tells the
/// landing then, and one still working tells it later: either way after every borrow of the submission has ended.
///
/// What an implementor owes, since no type can say it:
/// - a permit's range, like a region's bytes and a hold's view, lies at one address wherever the value that owns it
///   is moved: a submission is moved into its landing after `begin`, while the device may already be working on it;
/// - nothing a begun submission touches is released, reused or unmapped before its landing is told, on any path:
///   a device error, a lost device and an unwinding caller included. Work that failed is told as failed, with the
///   submission whole; work whose end the device cannot report keeps its landing, and so the submission, forever;
/// - `finish` tells its landing exactly once, and never from inside `begin`.
pub trait Queues: Device + 'static {
    /// The owned form of a lent range: its owner's memory (an engine's graph input, a cache's row), given to one
    /// submission and handed back at its landing. The range it names does not move when the permit does.
    type Permit: Send + 'static;
    /// One submission's work once it borrows nothing: encoded and waiting, running, or done.
    type Begun: Send + 'static;

    /// The range `permit` lends, borrowed only while a submission is begun.
    fn lend(permit: &mut Self::Permit) -> Self::Lent<'_>;

    /// Encode `steps` over `scope` as one submission, and start it or leave it ready. Refused before any device
    /// work. What this returns borrows nothing of `scope`.
    ///
    /// # Safety
    /// Everything `scope` borrows stays where it is, read by nobody who is not shared with and written by nobody
    /// else, until the landing [`Queues::finish`] is given for this work has been told.
    unsafe fn begin(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Self::Begun, Refused>;

    /// Commit `begun` if it waits, and tell `landed` once, when the device reports the work's final status.
    fn finish<L: Lands>(&self, begun: Self::Begun, landed: L);
}
