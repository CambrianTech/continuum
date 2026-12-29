//! The fit as an owned submission: everything it touches, kept through the device's work (see [`crate::queued`]).

use super::{Fit, FitRefused, Fitting, Plan};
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
    /// As [`Queues::begin`]: `source`, the plan and rows of `rows`, and the lent range stay where they are,
    /// written by nobody else, until the device has ended the work this returns, or it is dropped uncommitted.
    pub unsafe fn begin_into<H: Hold>(&self, device: &D, source: &H, rows: Rows<'_>, fitted: D::Lent<'_>) -> Result<D::Begun, FitRefused> {
        let Rows { plan, working } = rows;
        plan.holds(source.view().len(), D::lent_len(&fitted))?;
        let Plan { steps, .. } = plan;
        let shared = [Read::View(source.view()), Read::Tables(&plan.tables)];
        let mut scope = Scope { shared: &shared, held: &mut [crate::Writable::Scratch(working)], lent: &mut [fitted] };
        // SAFETY: the caller's promise is `Queues::begin`'s
        self.with_steps(steps, Slot::Lent(0), |steps| unsafe { device.begin(&mut scope, steps) }).map_err(FitRefused::from)
    }

    /// As [`Fit::run_into`], without waiting: `submission` owns the frame, the plan and the destination, and comes
    /// back through `landed` when the device reports the work's final status (see [`crate::queued`]). Refused
    /// before any device work, everything comes back here.
    pub fn queue<H: Hold, L: Landed<D, H>>(&self, device: &D, mut submission: Submission<D, H>, landed: L) -> Result<(), Box<Unqueued<D, H, L>>> {
        // every borrow of the submission ends with this block: what it gives back borrows nothing
        let begun = {
            let Submission { source, fitting, into } = &mut submission;
            // SAFETY: the submission owns all three ranges through Landing::land.
            unsafe { self.begin_into(device, source, fitting.rows(), D::lend(into)) }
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
