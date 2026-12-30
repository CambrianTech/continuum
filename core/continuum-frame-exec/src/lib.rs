//! A planned capture run on `continuum-pass`'s devices: [`Views`] is `frame-graph`'s [`Backend`] over any device
//! that queues, so the CPU reference and every GPU adapter run the same plan.
//!
//! `frame-graph` decides WHAT is made of a capture (the distinct views its due readers share); `continuum-pass`
//! owns HOW a kernel runs where the bytes lie. This crate is only their meeting, so neither knows the other and a
//! change to a plan's descriptors rebuilds this crate and no engine.
//!
//! Existing owners used, none copied: each colour view is the fit of the held frame (every layout, turn and part
//! the fit already reads) and each luma view is the fit's luma plan (one upright full-range byte a pixel, at the
//! size the plan resolved), a plan is made once per layout and target and shared, and the whole batch is ONE queued
//! submission (`Fit::queue`): the frame is bound once, nobody waits on the device, and the frame's hold and every
//! destination stay the submission's until it lands, whoever has stopped listening by then.
//!
//! What is the caller's: the frame's token ([`Source`]: what keeps it and where its planes lie; anything else it
//! carries rides with it untouched and comes back at the landing), what each output key means ([`Fitted`]), and
//! where outputs are written and where they return ([`Outputs`]).
//!
//! Filter steps ride the same submission. A plan's filter type is a [`FilterId`] this backend gave for one immutable
//! stage (`continuum-pass`'s compiled filter with its parameters; see [`filters`]). A view or a filter output that
//! only later steps read is written to a plane the submission holds, never leased: those planes come back at the
//! landing ([`Views::reuse_plane`]) and are taken again by the next capture. Only what a reader was bound to is
//! leased from [`Outputs`].
//!
//! A port that is BOTH bound to a reader and read by a later step is made once, into a held plane, and that plane
//! is what its reader gets: [`Made::shared`] says which plane of the landed submission it is, to read where it lies
//! and give back ([`Views::reuse_plane`]) when its last reader is done. Nothing is made twice and nothing is copied;
//! an owner that must have such an output in memory of its own copies it there itself.
//!
//! Not here yet, and refused by name rather than approximated: several tiles on one canvas ([`Unrun::Tiles`]); a
//! filter over a colour view's floats ([`Unrun::FilterOfColour`]); a filter with no input ([`Unrun::NoInput`]). The luma of a packed colour
//! surface is refused by the fit ([`FitRefused::LumaOfPacked`]): it has no luma plane.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::num::NonZeroU32;
use std::sync::Arc;

use continuum_blocks::{Region, Regions};
use continuum_frame::FrameView;
use frame_graph::{Backend, Batch, Channels, Input, Port};

use continuum_pass::filter::stage::Stage;
use continuum_pass::filter::INPUTS_MOST;
use continuum_pass::fit::{Applied, Dest, Fit, FitRefused, Fits, Fitting, Framed, Feed, Landed, One, Plan, Plane, Submission, Target, Within};
use continuum_pass::{Addressed, Grid, Hold, Queues, Ran, Refused};

pub mod filters;
pub use filters::{FilterId, Untuned};

/// What an output key says of the tensor its reader takes: its normalization, resampling and how its colours lie,
/// at the size the plan resolved.
pub trait Fitted: Copy + Eq + Send + 'static {
    fn target(&self, size: (NonZeroU32, NonZeroU32)) -> Target;
}

/// A capture's frame as the backend takes it: where its planes lie in the range its hold keeps, in the layout's own
/// order, and the hold itself. Whatever else the token carries is its owner's and is never read here.
pub trait Source {
    type Hold: Hold;
    fn planes(&self) -> &[Plane];
    fn hold(self) -> Self::Hold;
}

/// Where a batch's outputs go and where they come back.
pub trait Outputs<D: Queues, H: Hold, K> {
    type Landing: Arrives<D, H, K>;
    type Refused;
    /// The range one view is written to, `bytes` long, leased from its owner for one submission. What is written
    /// there is `viewed.channels`' to say: a colour view's floats, or a luma view's bytes (one a pixel of
    /// `viewed.view.size`, in a range that ends on a whole word: up to three bytes past the plane are never
    /// written). Never the length's.
    fn lease(&mut self, viewed: Viewed<K>, bytes: usize) -> Result<D::Permit, Self::Refused>;
    /// The range a filter's output is written to, when a reader was bound to it: `filtered.bytes` long.
    fn lease_filtered(&mut self, filtered: Filtered) -> Result<D::Permit, Self::Refused>;
    /// Where the submission made by this batch is handed when the device reports its work's final status.
    fn landing(&mut self) -> Self::Landing;
}

/// A batch back from the device: a sink on a thread of the device's, as [`Landed`] is.
pub trait Arrives<D: Queues, H: Hold, K>: Send + 'static {
    fn arrived(self, made: Made<D, H, K>, ran: Result<Ran, Refused>);
}

/// One view as its output's owner is told of it: the key it was asked under, what of the capture it shows, and
/// whether it is the luma plane (one upright full-range byte a pixel) or colour (the key's floats). Two views that
/// differ only in `channels` are two outputs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewed<K> {
    pub key: K,
    pub view: FrameView,
    pub channels: Channels,
}

/// A filter output a reader was bound to: which step of the batch made it (`Port::Filter(step)`), the grid of
/// cells it has, how many bytes a cell is, and how long its lease must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filtered {
    pub step: usize,
    pub grid: Grid,
    pub channels: u32,
    pub bytes: usize,
}

/// An output a reader was bound to that later steps of its batch read too: it was made once, into a plane the
/// landed submission holds, and this says which.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shared<K> {
    /// A luma view: the plane of `submission.within[within]`.
    View { viewed: Viewed<K>, within: usize },
    /// A filter's output: the held plane `submission.stages[filtered.step]` wrote, `filtered.bytes` long.
    Filter { filtered: Filtered },
}

/// Everything one batch touched, whole: the frame's hold, each view's plan, rows and destination, and beside each
/// leased fit the view it was made for, in the same order. The submission's stages are the batch's steps, in the
/// batch's order: stage `n` is `Port::Filter(n)`. `shared` lists the bound outputs that were held, not leased.
pub struct Made<D: Queues, H: Hold, K> {
    pub submission: Submission<D, H>,
    pub views: Vec<Viewed<K>>,
    pub shared: Vec<Shared<K>>,
}

/// How many views one submission carries to the device. Dropping it waits for nothing and releases nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Queued {
    pub views: usize,
}

/// Why a batch was not queued. Nothing ran, and everything it was given has gone back to its owner.
#[derive(Debug, thiserror::Error)]
pub enum Unrun<R> {
    #[error("the batch has views and was given no frame")]
    NoSource,
    #[error("several tiles, or one that is not the whole canvas: a composite is not run here yet")]
    Tiles,
    #[error(transparent)]
    Fit(#[from] FitRefused),
    #[error("no destination for a view")]
    Lease(R),
    #[error("a filter reads {0:?}, which nothing before it in the batch makes")]
    NotMade(Port),
    #[error("a filter reads a colour view's floats: filters here read byte planes")]
    FilterOfColour,
    #[error("a filter with no input has no grid to run over")]
    NoInput,
    #[error("a filter's inputs are {0:?} and {1:?}: one run has one grid")]
    Grids(Grid, Grid),
    #[error("{0:?} names no filter of this backend")]
    NoFilter(FilterId),
}

/// The views of each capture, made on `D`.
pub struct Views<D: Fits, O> {
    device: D,
    fit: Fit<D>,
    regions: Arc<dyn Regions>,
    /// Each layout and target fitted in this batch or the one before: a view that stops being asked for costs
    /// nothing two batches later, and one asked for every capture is planned once.
    plans: Vec<Planned>,
    /// Working rows back from landed submissions, for the next fit of their plan: per plan, never more sets than
    /// its last batch took, so a burst's rows are let go as soon as captures are serial again.
    idle: Vec<Fitting>,
    /// The filters a plan may name.
    filters: filters::Filters<D>,
    /// Planes back from landed submissions, for the next capture's intermediates: never more than the last batch
    /// took.
    planes: Vec<Addressed<Region>>,
    took: usize,
    batch: u64,
    outputs: O,
}

/// What one batch has gathered so far: handed to the device whole, or given back whole.
struct Work<D: Queues, K> {
    fits: Vec<One<D>>,
    views: Vec<Viewed<K>>,
    within: Vec<Within>,
    stages: Vec<Applied<D>>,
    shared: Vec<Shared<K>>,
}

/// What a view is made into: a projector's floats, or the luma plane alone at the size the plan resolved.
#[derive(Clone, Copy)]
enum Wanted {
    Colour(Target),
    Luma((NonZeroU32, NonZeroU32)),
}

/// A plan kept, the batch that last asked for it, and how many sets of its rows that batch took.
struct Planned {
    used: u64,
    took: usize,
    plan: Arc<Plan>,
}

impl<D: Fits, O> Views<D, O> {
    pub fn new(device: D, regions: Arc<dyn Regions>, outputs: O) -> Result<Self, Refused> {
        let fit = device.fit()?;
        Ok(Self { device, fit, regions, plans: Vec::new(), idle: Vec::new(), filters: filters::Filters::default(), planes: Vec::new(), took: 0, batch: 0, outputs })
    }

    /// A stage a plan may name from now on, by the id this returns.
    pub fn filter(&mut self, stage: Arc<dyn Stage<D>>) -> FilterId {
        self.filters.add(stage)
    }

    /// The filter `id` names with other parameters (its own parameter bytes, whole), under a new id. `id` keeps
    /// naming the parameters it always did, until it is retired: a chain is moved to new parameters by naming the
    /// new id, so work planned or in flight under the old one is never changed under it.
    pub fn tuned(&mut self, id: FilterId, params: &[u8]) -> Result<FilterId, Untuned> {
        self.filters.tuned(id, params)
    }

    /// `id` names nothing from now on. Whether it did. A submission in flight keeps the stage it holds.
    pub fn retire(&mut self, id: FilterId) -> bool {
        self.filters.retire(id)
    }

    /// A plane a landed submission held for its own stages: kept for the next capture's.
    pub fn reuse_plane(&mut self, plane: Addressed<Region>) {
        self.planes.push(plane);
    }

    pub fn outputs(&mut self) -> &mut O {
        &mut self.outputs
    }

    /// Rows a landed submission no longer needs: kept for the next fit of their plan, dropped when no view asks for
    /// that plan any more.
    pub fn reuse(&mut self, rows: Fitting) {
        if self.plans.iter().any(|kept| rows.uses(&kept.plan)) {
            self.idle.push(rows);
        }
    }

    /// For the owner of this node's memory, under pressure: every set of working rows not in flight and every plan
    /// no submission holds is let go, and made again by the next capture that asks. Returns the bytes of working
    /// rows released. A submission in flight keeps everything it holds; its rows are dropped when they come back.
    pub fn relieve(&mut self) -> usize {
        let released = self.idle.iter().map(Fitting::working_bytes).chain(self.planes.iter().map(Addressed::bytes)).sum();
        self.idle.clear();
        self.planes.clear();
        self.plans.clear();
        released
    }

    fn plan(&mut self, framed: Framed, wanted: Wanted) -> Result<Arc<Plan>, FitRefused> {
        let batch = self.batch;
        let is_it = |plan: &Plan| match wanted {
            Wanted::Colour(target) => plan.is_for(&framed, &target),
            Wanted::Luma(size) => plan.is_luma_for(&framed, size),
        };
        if let Some(kept) = self.plans.iter_mut().find(|kept| is_it(&kept.plan)) {
            kept.used = batch;
            return Ok(Arc::clone(&kept.plan));
        }
        let plan = Arc::new(match wanted {
            Wanted::Colour(target) => Plan::new(&*self.regions, framed, target)?,
            Wanted::Luma(size) => Plan::luma(&*self.regions, framed, size)?,
        });
        self.plans.push(Planned { used: batch, took: 0, plan: Arc::clone(&plan) });
        Ok(plan)
    }

    fn rows(&mut self, plan: &Arc<Plan>) -> Result<Fitting, FitRefused> {
        if let Some(kept) = self.plans.iter_mut().find(|kept| Arc::ptr_eq(&kept.plan, plan)) {
            kept.took += 1;
        }
        match self.idle.iter().position(|rows| rows.uses(plan)) {
            Some(at) => Ok(self.idle.swap_remove(at)),
            None => plan.working(&*self.regions),
        }
    }

    /// The batch is over: plans nobody asked for in it or the one before go, and their idle rows with them; a plan
    /// this batch asked for keeps at most as many idle sets as the batch took.
    fn turn(&mut self) {
        self.planes.truncate(self.took);
        self.took = 0;
        let Self { plans, idle, batch, .. } = self;
        plans.retain(|kept| kept.used.saturating_add(1) >= *batch);
        for kept in plans.iter_mut() {
            if kept.used == *batch {
                let mut spare = kept.took;
                idle.retain(|rows| {
                    let keep = !rows.uses(&kept.plan) || spare > 0;
                    if rows.uses(&kept.plan) {
                        spare = spare.saturating_sub(1);
                    }
                    keep
                });
            }
            kept.took = 0;
        }
        idle.retain(|rows| plans.iter().any(|kept| rows.uses(&kept.plan)));
        *batch = batch.saturating_add(1);
    }
}

/// A batch's landing: the views it was planned for travel beside the submission to its owner.
struct Landing<L, K> {
    arrives: L,
    views: Vec<Viewed<K>>,
    shared: Vec<Shared<K>>,
}

impl<D: Queues, H: Hold, K: Send + 'static, L: Arrives<D, H, K>> Landed<D, H> for Landing<L, K> {
    fn landed(self, submission: Submission<D, H>, ran: Result<Ran, Refused>) {
        let Self { arrives, views, shared } = self;
        arrives.arrived(Made { submission, views, shared }, ran);
    }
}

impl<D, O, K, T> Backend<K, FilterId, T> for Views<D, O>
where
    D: Queues + Fits,
    K: Fitted,
    T: Source,
    O: Outputs<D, T::Hold, K>,
{
    type Ticket = Queued;
    type Error = Unrun<O::Refused>;

    fn submit(&mut self, batch: &Batch<'_, K, FilterId>, mut inputs: impl Iterator<Item = Input<T>>) -> Result<Queued, Self::Error> {
        let made = self.queue(batch, (inputs.next(), inputs.next()));
        self.turn();
        made
    }
}

impl<D: Queues + Fits, O> Views<D, O> {
    fn queue<K: Fitted, T: Source>(&mut self, batch: &Batch<'_, K, FilterId>, inputs: (Option<Input<T>>, Option<Input<T>>)) -> Result<Queued, Unrun<O::Refused>>
    where
        O: Outputs<D, T::Hold, K>,
    {
        let Input { placement: placed, source } = match inputs {
            (Some(only), None) => only,
            (None, _) => return Err(Unrun::NoSource),
            (Some(_), Some(_)) => return Err(Unrun::Tiles),
        };
        let whole = batch.canvas().map(|canvas| canvas.upright_size());
        if placed.left != 0 || placed.top != 0 || whole != Some((placed.width, placed.height)) {
            return Err(Unrun::Tiles);
        }
        // a few descriptors per batch (one per distinct view and step), beside a device round trip
        let mut work = Work { fits: Vec::with_capacity(batch.views.len()), views: Vec::with_capacity(batch.views.len()), within: Vec::new(), stages: Vec::new(), shared: Vec::new() };
        if let Err(unrun) = self.gather(batch, &source, &mut work) {
            self.keep(work.fits, work.within, work.stages);
            return Err(unrun);
        }
        let Work { fits, views, within, stages, shared } = work;
        let queued = Queued { views: fits.len() + within.len() };
        let landing = Landing { arrives: self.outputs.landing(), views, shared };
        match self.fit.queue(&self.device, Submission { source: source.hold(), fits, within, stages }, landing) {
            Ok(()) => Ok(queued),
            Err(unqueued) => {
                let Submission { fits, within, stages, .. } = unqueued.submission;
                self.keep(fits, within, stages);
                Err(Unrun::Fit(unqueued.refused))
            }
        }
    }

    /// Everything `batch` makes of `source`, each port placed: what later steps read is held (and listed as shared
    /// when a reader was bound to it too), what only a reader was bound to is leased. On a refusal, what `work`
    /// holds so far is its caller's to give back.
    fn gather<K: Fitted, T: Source>(&mut self, batch: &Batch<'_, K, FilterId>, source: &T, work: &mut Work<D, K>) -> Result<(), Unrun<O::Refused>>
    where
        O: Outputs<D, T::Hold, K>,
    {
        // whether later steps read a port, and whether a reader was bound to it as well
        let placed = |port: Port| (batch.feeds(port), batch.bound().contains(&port));
        // where each view and each step left a plane the batch's later steps may read, and its grid
        let mut held: Vec<Option<(Feed, Grid)>> = Vec::with_capacity(batch.views.len());
        for (at, view) in batch.views.iter().enumerate() {
            let (feeds, leaves) = placed(Port::View(at));
            let framed = Framed::of(&view.input.surface, source.planes(), view.input.region)?;
            let wanted = match view.channels {
                Channels::Luma => Wanted::Luma(view.input.size),
                Channels::Color if feeds => return Err(Unrun::FilterOfColour),
                Channels::Color => Wanted::Colour(view.output.target(view.input.size)),
            };
            let plan = self.plan(framed, wanted)?;
            let fitting = self.rows(&plan)?;
            let viewed = Viewed { key: view.output, view: view.input, channels: view.channels };
            if feeds {
                if leaves {
                    work.shared.push(Shared::View { viewed, within: work.within.len() });
                }
                let (wide, tall) = view.input.size;
                held.push(Some((Feed::Fit(work.within.len()), Grid { width: wide.get(), height: tall.get() })));
                match self.plane(plan.fitted_bytes()) {
                    Ok(plane) => work.within.push(Within { fitting, plane }),
                    Err(refused) => {
                        self.idle.push(fitting);
                        return Err(refused.into());
                    }
                }
                continue;
            }
            match self.outputs.lease(viewed, plan.leased_bytes()) {
                Ok(into) => work.fits.push(One { fitting, into }),
                Err(refused) => {
                    self.idle.push(fitting);
                    return Err(Unrun::Lease(refused));
                }
            }
            work.views.push(viewed);
            held.push(None);
        }
        let mut made: Vec<Option<(Feed, Grid)>> = Vec::with_capacity(batch.steps().len());
        for (step, applied) in batch.steps().enumerate() {
            let (feeds, leaves) = placed(Port::Filter(step));
            let stage = Arc::clone(self.filters.get(*applied.filter).ok_or(Unrun::NoFilter(*applied.filter))?);
            let (mut reads, mut over) = ([Feed::Fit(0); INPUTS_MOST], None);
            if applied.inputs.len() > INPUTS_MOST {
                return Err(FitRefused::from(Refused::Arity { kernel: stage.name(), binds: stage.inputs().len(), given: applied.inputs.len() }).into());
            }
            for (read, input) in reads.iter_mut().zip(applied.inputs) {
                let found = match *input {
                    Port::View(view) => held.get(view),
                    Port::Filter(earlier) => made.get(earlier),
                };
                let (from, grid) = found.copied().flatten().ok_or(Unrun::NotMade(*input))?;
                match over {
                    Some(other) if other != grid => return Err(Unrun::Grids(other, grid)),
                    _ => over = Some(grid),
                }
                *read = from;
            }
            let grid = over.ok_or(Unrun::NoInput)?;
            let channels = stage.output_channels();
            let cells = (grid.width as usize).checked_mul(grid.height as usize);
            let bytes = cells.and_then(|cells| cells.checked_mul(channels as usize)).ok_or(FitRefused::TooLarge)?;
            let into = match feeds {
                true => {
                    if leaves {
                        work.shared.push(Shared::Filter { filtered: Filtered { step, grid, channels, bytes } });
                    }
                    Dest::Held(self.plane(bytes)?)
                }
                false => {
                    let filtered = Filtered { step, grid, channels, bytes: bytes.next_multiple_of(std::mem::size_of::<u32>()) };
                    Dest::Lent(self.outputs.lease_filtered(filtered).map_err(Unrun::Lease)?)
                }
            };
            made.push(feeds.then_some((Feed::Stage(step), grid)));
            work.stages.push(Applied { stage, reads, read: applied.inputs.len(), into, grid });
        }
        Ok(())
    }

    /// A plane of `bytes` for one submission's own stages: one a landed submission gave back when it holds enough,
    /// otherwise a new one.
    fn plane(&mut self, bytes: usize) -> Result<Addressed<Region>, FitRefused> {
        self.took += 1;
        match self.planes.iter().position(|plane| plane.bytes() >= bytes) {
            Some(at) => Ok(self.planes.swap_remove(at)),
            None => Ok(Addressed::new(self.regions.region(bytes)?)),
        }
    }

    /// What a batch that did not run had taken: its rows and planes are kept for the next; its leases are let go.
    fn keep(&mut self, fits: Vec<One<D>>, within: Vec<Within>, stages: Vec<Applied<D>>) {
        self.idle.extend(fits.into_iter().map(|one| one.fitting));
        for Within { fitting, plane } in within {
            self.idle.push(fitting);
            self.planes.push(plane);
        }
        for applied in stages {
            if let Dest::Held(plane) = applied.into {
                self.planes.push(plane);
            }
        }
    }
}

#[cfg(test)]
mod tests;
