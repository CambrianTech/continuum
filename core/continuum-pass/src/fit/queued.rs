//! The fit as an owned submission: everything it touches, kept through the device's work (see [`crate::queued`]).

use super::{Fit, FitRefused, Fitting};
use crate::queued::{Hold, Lands, Queues};
use crate::{Ran, Read, Refused, Scope, Slot};

/// Everything one fit touches, owned: the frame it reads, its plan and scratch, and where the fitted frame goes.
pub struct Submission<D: Queues, H: Hold> {
    pub source: H,
    pub fitting: Fitting,
    pub into: D::Permit,
}

/// Where a landed submission goes: its owner, with what the device said of its work.
pub trait Landed<D: Queues, H: Hold>: Send + 'static {
    fn landed(self, submission: Submission<D, H>, ran: Result<Ran, Refused>);
}

/// A committed submission on its way to its owner: the one name for it between `queue` and `landed`.
pub(crate) struct Landing<D: Queues, H: Hold, L: Landed<D, H>> {
    /// A box's allocation, given back to a box exactly once: by [`Lands::land`] or by [`Landing::apart`]. Dropped
    /// without either (a device that never reported), the submission stays held.
    at: *mut Submission<D, H>,
    landed: L,
}

// SAFETY: the submission it names is owned by this landing alone and is `Send` (its hold, its plan's regions and
// its permit are), and so is `landed`.
unsafe impl<D: Queues, H: Hold, L: Landed<D, H>> Send for Landing<D, H, L> {}

impl<D: Queues, H: Hold, L: Landed<D, H>> Landing<D, H, L> {
    /// Take `submission` for one commit. The returned borrow is the device's to encode from; it ends before the
    /// landing can run only because the caller commits last.
    pub(crate) fn of(submission: Box<Submission<D, H>>, landed: L) -> Self {
        Self { at: Box::into_raw(submission), landed }
    }

    /// The submission, to encode from.
    ///
    /// # Safety
    /// The landing has not landed, and the borrow is not used after the commit that hands the landing to a device.
    pub(crate) unsafe fn submission<'s>(&self) -> &'s mut Submission<D, H> {
        // SAFETY: `at` is a live box's allocation until this landing lands or is taken apart (the caller's promise)
        unsafe { &mut *self.at }
    }

    /// A commit that was refused before any device work: the submission and its sink, back whole.
    pub(crate) fn apart(self) -> (Submission<D, H>, L) {
        // SAFETY: `at` came from `Box::into_raw` in `of` and nothing has given it back
        (*unsafe { Box::from_raw(self.at) }, self.landed)
    }
}

impl<D: Queues, H: Hold, L: Landed<D, H>> Lands for Landing<D, H, L> {
    fn land(self, ran: Result<Ran, Refused>) {
        let (submission, landed) = self.apart();
        landed.landed(submission, ran);
    }
}

/// A submission that was not queued: why, and everything it was given, whole.
pub struct Unqueued<D: Queues, H: Hold, L> {
    pub refused: FitRefused,
    pub submission: Submission<D, H>,
    pub landed: L,
}

impl<D: Queues> Fit<D> {
    /// As [`Fit::run_into`], without waiting: `submission` owns the frame, the plan and the destination, and comes
    /// back through `landed` when the device reports the work's final status (see [`crate::queued`]). Refused
    /// before any device work, everything comes back here.
    pub fn queue<H: Hold, L: Landed<D, H>>(&self, device: &D, submission: Submission<D, H>, landed: L) -> Result<(), Box<Unqueued<D, H, L>>> {
        let mut submission = Box::new(submission);
        let lent = D::lent_len(&D::lend(&mut submission.into));
        if let Err(refused) = submission.fitting.holds(submission.source.view().len(), lent) {
            return Err(Box::new(Unqueued { refused, submission: *submission, landed }));
        }
        let landing = Landing::of(submission, landed);
        // SAFETY: the landing has not landed, and `owned` is last used by the commit below
        let owned = unsafe { landing.submission() };
        let Fitting { steps, tables, working, .. } = &mut owned.fitting;
        let shared = [Read::View(owned.source.view()), Read::Region(tables)];
        let mut scope = Scope { shared: &shared, held: &mut [working], lent: &mut [D::lend(&mut owned.into)] };
        let committed = self.with_steps(steps, Slot::Lent(0), |steps| match steps {
            // SAFETY: everything `scope` borrows is the boxed submission's, which the landing alone names and
            // gives to nobody until the device tells it
            Ok(steps) => unsafe { device.commit(&mut scope, steps, landing) },
            Err(refused) => Err((refused, landing)),
        });
        committed.map_err(|(refused, landing)| {
            let (submission, landed) = landing.apart();
            Box::new(Unqueued { refused: refused.into(), submission, landed })
        })
    }
}
