//! The fit as an owned submission: everything it touches, kept through the device's work (see [`crate::queued`]).

use std::sync::Arc;

use super::{At, Fit, FitRefused, Fitting, Plan};
use crate::filter::stage::Stage;
use crate::filter::INPUTS_MOST;
use crate::queued::{Hold, Lands, Queues};
use crate::{Addressed, Grid, Ran, Read, Refused, Scope, Slot, Writable};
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

/// A fit whose plane only later stages of the same submission read: it is written to memory the submission holds,
/// never lent to an owner outside it.
pub struct Within {
    pub fitting: Fitting,
    pub plane: Addressed<Region>,
}

/// What a stage reads: the plane of one of its submission's [`Within`] fits, or what an earlier stage made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feed {
    Fit(usize),
    Stage(usize),
}

/// How a plane's bytes lie: its grid and the bytes each cell holds. A stage reads a plane as the layout its producer
/// made it in, or not at all: room for the bytes says nothing of where each cell's are (a plane recycled from a
/// larger use holds more than its layout, and two channels read as one are the wrong bytes at every cell).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Laid {
    pub grid: Grid,
    pub channels: u32,
}

/// Where a stage writes: a range its reader's owner lent (nothing later in the submission reads it), or a plane the
/// submission holds for the stages after it.
pub enum Dest<D: Queues> {
    Lent(D::Permit),
    Held(Addressed<Region>),
}

/// One filter run of a submission: the stage (its filter and the parameters this run has, held until the
/// submission lands), what it reads in port order, where it writes, and the grid all of them have.
pub struct Applied<D: Queues> {
    pub stage: Arc<dyn Stage<D>>,
    pub reads: [Feed; INPUTS_MOST],
    pub read: usize,
    pub into: Dest<D>,
    pub grid: Grid,
}

/// Everything a submission touches, owned: the frame it reads, each fit of that frame (its plan, its scratch and
/// its destination), and each filter run over what the fits made. Several views of one frame and the filters over
/// them are one submission: one hold, one round trip to the device. Stages run in order, after every fit.
pub struct Submission<D: Queues, H: Hold> {
    pub source: H,
    pub fits: Vec<One<D>>,
    pub within: Vec<Within>,
    pub stages: Vec<Applied<D>>,
}

impl<D: Queues, H: Hold> Submission<D, H> {
    /// One fit of `source`.
    pub fn one(source: H, fitting: Fitting, into: D::Permit) -> Self {
        Self { fits: vec![One { fitting, into }], ..Self::of(source) } // one small list per submission, beside a device round trip
    }

    /// A submission over `source` with nothing to make yet.
    pub fn of(source: H) -> Self {
        Self { source, fits: Vec::new(), within: Vec::new(), stages: Vec::new() }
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
        // SAFETY: the submission owns the frame, every fit's ranges, and every stage with its parameters and planes
        // through Landing::land; every borrow of it ends with this call, and what that gives back borrows nothing.
        let begun = unsafe { self.begin_staged(device, &mut submission) };
        match begun {
            Ok(begun) => {
                device.finish(begun, Landing { submission, landed });
                Ok(())
            }
            Err(refused) => Err(Box::new(Unqueued { refused, submission, landed })),
        }
    }

    /// Every fit of `submission` and then every stage, encoded as one submission. The scope is laid out as it is
    /// read: the frame shared first and each fit's tables after it; each fit's rows held, a [`Within`] fit's plane
    /// beside its rows, a stage's held plane after those; lent ranges in the order they are met.
    ///
    /// # Safety
    /// As [`Queues::begin`], for everything `submission` owns.
    unsafe fn begin_staged<H: Hold>(&self, device: &D, submission: &mut Submission<D, H>) -> Result<D::Begun, FitRefused> {
        let Submission { source, fits, within, stages } = submission;
        let frame = source.view();
        // a few descriptors per submission (one per fit and per stage), beside a device round trip
        let (mut shared, mut held, mut lent) = (vec![Read::View(frame)], Vec::new(), Vec::new());
        let (mut plans, mut ats, mut planes) = (Vec::new(), Vec::new(), Vec::new());
        for One { fitting, into } in fits.iter_mut() {
            let (Rows { plan, working }, fitted) = (fitting.rows(), D::lend(into));
            plan.holds(frame.len(), D::lent_len(&fitted))?;
            ats.push(At::of(shared.len(), held.len(), Slot::Lent(lent.len())));
            shared.push(Read::Tables(&plan.tables));
            held.push(Writable::Scratch(working));
            lent.push(fitted);
            plans.push(plan);
        }
        for Within { fitting, plane } in within.iter_mut() {
            let Rows { plan, working } = fitting.rows();
            plan.holds(frame.len(), plane.mapped_len())?;
            ats.push(At::of(shared.len(), held.len(), Slot::Held(held.len() + 1)));
            planes.push((Slot::Held(held.len() + 1), plan.plane()));
            shared.push(Read::Tables(&plan.tables));
            held.push(Writable::Scratch(working));
            held.push(Writable::Scratch(plane));
            plans.push(plan);
        }
        if plans.is_empty() {
            return Err(FitRefused::NoFits);
        }
        // each stage's slots, one after another: its inputs in port order, then its output
        let (mut slots, mut runs, mut made) = (Vec::new(), Vec::new(), Vec::new());
        for (nth, Applied { stage, reads, read, into, grid }) in stages.iter_mut().enumerate() {
            let filter: &dyn Stage<D> = &**stage;
            let cells = (grid.width as usize).checked_mul(grid.height as usize).ok_or(FitRefused::TooLarge)?;
            let bytes = |channels: u32| cells.checked_mul(channels as usize).ok_or(FitRefused::TooLarge);
            let reads = reads.get(..*read).ok_or(Refused::Arity { kernel: filter.name(), binds: filter.inputs().len(), given: *read })?;
            if reads.len() != filter.inputs().len() {
                return Err(Refused::Arity { kernel: filter.name(), binds: filter.inputs().len(), given: reads.len() }.into());
            }
            let at = slots.len();
            for (port, from) in filter.inputs().iter().zip(reads) {
                let found: Option<&(Slot, Option<Laid>)> = match *from {
                    Feed::Fit(fit) => planes.get(fit),
                    Feed::Stage(earlier) => made.get(earlier).and_then(Option::as_ref),
                };
                let (slot, made) = *found.ok_or(FitRefused::NotHeld { stage: nth, from: *from })?;
                let reads = Laid { grid: *grid, channels: port.channels };
                match made {
                    Some(made) if made == reads => slots.push(slot),
                    Some(made) => return Err(FitRefused::LaidDifferently { stage: nth, from: *from, made, reads }),
                    None => return Err(FitRefused::NotAPlane { stage: nth, from: *from }),
                }
            }
            let makes = Laid { grid: *grid, channels: filter.output_channels() };
            let needs = bytes(makes.channels)?;
            let (slot, holds, kept) = match into {
                Dest::Lent(permit) => {
                    let range = D::lend(permit);
                    let holds = D::lent_len(&range);
                    lent.push(range);
                    (Slot::Lent(lent.len() - 1), holds, None)
                }
                Dest::Held(plane) => {
                    let holds = plane.mapped_len();
                    held.push(Writable::Scratch(plane));
                    (Slot::Held(held.len() - 1), holds, Some((Slot::Held(held.len() - 1), Some(makes))))
                }
            };
            if needs > holds {
                return Err(FitRefused::PlaneShort { stage: nth, needs, holds });
            }
            slots.push(slot);
            made.push(kept);
            runs.push((filter, at, *grid));
        }
        let mut steps = Vec::new();
        for (plan, at) in plans.iter().zip(&ats) {
            self.steps_at(&plan.steps, at, |made| {
                steps.extend_from_slice(made);
                Ok(())
            })?;
        }
        for (filter, at, grid) in &runs {
            steps.push(filter.step(&slots[*at..*at + filter.inputs().len() + 1], *grid)?);
        }
        let mut scope = Scope { shared: &shared, held: &mut held, lent: &mut lent };
        // SAFETY: the caller's promise is `Queues::begin`'s
        unsafe { device.begin(&mut scope, &steps) }.map_err(FitRefused::from)
    }
}
