//! The fit as an owned submission: everything it touches, kept through the device's work (see [`crate::queued`]).

use super::{At, Fit, FitRefused, Fitting, Plan};
use crate::queued::{Hold, Lands, Queues};
use crate::{Addressed, Ran, Read, Refused, Scope, Slot};
use continuum_blocks::Region;
use continuum_host::mapped_region::Mapping;

/// A plan and one exclusive set of its intermediate rows, borrowed for one submission. A [`Fitting`] owns the two
/// together; an owner that keeps them apart (a layout's plan shared by every frame, the rows lent to one frame at
/// a time) brings them here.
pub struct Rows<'a> {
    plan: &'a Plan,
    working: &'a mut Addressed<Region>,
}

impl<'a> Rows<'a> {
    /// Refused when `working` holds fewer bytes than the plan's passes write between them.
    pub fn new(plan: &'a Plan, working: &'a mut Addressed<Region>) -> Result<Self, FitRefused> {
        match working.mapped_len() {
            holds if holds < plan.working_bytes => Err(FitRefused::WorkingShort { holds, writes: plan.working_bytes }),
            _ => Ok(Self { plan, working }),
        }
    }
}

impl Fitting {
    /// This fitting's plan and rows, for one submission.
    pub fn rows(&mut self) -> Rows<'_> {
        Rows { plan: &self.plan, working: &mut self.working }
    }
}

/// One fit of a submission: its plan and scratch, and where its fitted frame goes.
pub struct One<D: Queues> {
    pub fitting: Fitting,
    pub into: D::Permit,
}

/// Everything a submission touches, owned: the frame it reads, and each fit of that frame (its plan, its scratch and
/// its destination). Several views of one frame are one submission: one hold, one round trip to the device.
pub struct Submission<D: Queues, H: Hold> {
    pub source: H,
    pub fits: Vec<One<D>>,
}

impl<D: Queues, H: Hold> Submission<D, H> {
    /// One fit of `source`.
    pub fn one(source: H, fitting: Fitting, into: D::Permit) -> Self {
        Self { source, fits: vec![One { fitting, into }] } // one small list per submission, beside a device round trip
    }
}

/// Where a landed submission goes: its owner, with what the device said of its work.
pub trait Landed<D: Queues, H: Hold>: Send + 'static {
    fn landed(self, submission: Submission<D, H>, ran: Result<Ran, Refused>);
}

/// A begun submission on its way to its owner: the one name for it between `queue` and `landed`. Dropped untold (a
/// device that never reported and let go of its landing), the submission is released with it.
struct Landing<D: Queues, H: Hold, L: Landed<D, H>> {
    submission: Submission<D, H>,
    landed: L,
}

impl<D: Queues, H: Hold, L: Landed<D, H>> Lands for Landing<D, H, L> {
    fn land(self, ran: Result<Ran, Refused>) {
        self.landed.landed(self.submission, ran);
    }
}

/// A submission that was not queued: why, and everything it was given, whole.
pub struct Unqueued<D: Queues, H: Hold, L> {
    pub refused: FitRefused,
    pub submission: Submission<D, H>,
    pub landed: L,
}

impl<D: Queues> Fit<D> {
    /// The fit of `source` into `fitted`, encoded as one submission and not yet committed: for an owner that
    /// commits it in its own order and waits it behind its own fence (an engine's graph input, written ahead of
    /// the graph that reads it). Refused before any device work.
    ///
    /// # Safety
    /// As [`Fit::begin_all`].
    pub unsafe fn begin_into<H: Hold>(&self, device: &D, source: &H, rows: Rows<'_>, fitted: D::Lent<'_>) -> Result<D::Begun, FitRefused> {
        // SAFETY: the caller's promise is `begin_all`'s
        unsafe { self.begin_all(device, source, [(rows, fitted)]) }
    }

    /// Each of `fits` (a plan with its rows, and the range its fitted frame is written to) over the one `source`,
    /// encoded as ONE submission and not yet committed: the frame is bound once and every fit's passes ride the same
    /// round trip. Refused before any device work when any fit's frame or destination is short, or there is none.
    ///
    /// # Safety
    /// As [`Queues::begin`]: `source`, every plan and its rows, and every lent range stay where they are, written by
    /// nobody else, until the device has ended the work this returns, or it is dropped uncommitted.
    pub unsafe fn begin_all<'r, 'l, H: Hold>(&self, device: &D, source: &H, fits: impl IntoIterator<Item = (Rows<'r>, D::Lent<'l>)>) -> Result<D::Begun, FitRefused> {
        let frame = source.view();
        // a few descriptors per submission (one per fit), beside a device round trip
        let (mut shared, mut held, mut lent, mut plans) = (vec![Read::View(frame)], Vec::new(), Vec::new(), Vec::new());
        for (Rows { plan, working }, fitted) in fits {
            plan.holds(frame.len(), D::lent_len(&fitted))?;
            shared.push(Read::Tables(&plan.tables));
            held.push(crate::Writable::Scratch(working));
            lent.push(fitted);
            plans.push(plan);
        }
        if plans.is_empty() {
            return Err(FitRefused::NoFits);
        }
        let ats: Vec<At> = (0..plans.len()).map(|nth| At::nth(nth, Slot::Lent(nth))).collect(); // as above: one per fit
        let mut steps = Vec::new();
        for (plan, at) in plans.iter().zip(&ats) {
            self.steps_at(&plan.steps, at, |made| {
                steps.extend_from_slice(made);
                Ok(())
            })?;
        }
        let mut scope = Scope { shared: &shared, held: &mut held, lent: &mut lent };
        // SAFETY: the caller's promise is `Queues::begin`'s
        unsafe { device.begin(&mut scope, &steps) }.map_err(FitRefused::from)
    }

    /// As [`Fit::run_into`] for every fit of `submission`, without waiting: it owns the frame, the plans and the
    /// destinations, and comes back through `landed` when the device reports the work's final status (see
    /// [`crate::queued`]). Refused before any device work, everything comes back here.
    pub fn queue<H: Hold, L: Landed<D, H>>(&self, device: &D, mut submission: Submission<D, H>, landed: L) -> Result<(), Box<Unqueued<D, H, L>>> {
        // every borrow of the submission ends with this block: what it gives back borrows nothing
        let begun = {
            let Submission { source, fits } = &mut submission;
            let fits = fits.iter_mut().map(|One { fitting, into }| (fitting.rows(), D::lend(into)));
            // SAFETY: the submission owns the frame and every fit's ranges through Landing::land.
            unsafe { self.begin_all(device, &*source, fits) }
        };
        match begun {
            Ok(begun) => {
                device.finish(begun, Landing { submission, landed });
                Ok(())
            }
            Err(refused) => Err(Box::new(Unqueued { refused, submission, landed })),
        }
    }
}
