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
    /// As [`Fit::run_into`], without waiting: `submission` owns the frame, the plan and the destination, and comes
    /// back through `landed` when the device reports the work's final status (see [`crate::queued`]). Refused
    /// before any device work, everything comes back here.
    pub fn queue<H: Hold, L: Landed<D, H>>(&self, device: &D, mut submission: Submission<D, H>, landed: L) -> Result<(), Box<Unqueued<D, H, L>>> {
        // every borrow of the submission ends with this block: what it gives back borrows nothing
        let begun = {
            let Submission { source, fitting, into } = &mut submission;
            let mut lent = [D::lend(into)];
            match fitting.holds(source.view().len(), D::lent_len(&lent[0])) {
                Err(refused) => Err(refused),
                Ok(()) => {
                    let Fitting { steps, tables, working, .. } = fitting;
                    let shared = [Read::View(source.view()), Read::Region(tables)];
                    let mut scope = Scope { shared: &shared, held: &mut [working], lent: &mut lent };
                    self.with_steps(steps, Slot::Lent(0), |steps| match steps {
                        // SAFETY: everything `scope` borrows is the submission's: its regions and its permit's range
                        // lie where they are wherever it is moved (`Hold`, `Region`), and from here it is moved only
                        // into the landing, which gives it to nobody until the device has told it
                        Ok(steps) => unsafe { device.begin(&mut scope, steps) }.map_err(FitRefused::from),
                        Err(refused) => Err(refused.into()),
                    })
                }
            }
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
