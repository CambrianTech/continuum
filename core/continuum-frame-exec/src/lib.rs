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
//! Not here yet, and refused by type or by name rather than approximated: filter steps (the batch's filter type is
//! uninhabited) and several tiles on one canvas ([`Unrun::Tiles`]). The luma of a packed colour surface is refused by
//! the fit ([`FitRefused::LumaOfPacked`]): it has no luma plane.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::convert::Infallible;
use std::num::NonZeroU32;
use std::sync::Arc;

use continuum_blocks::Regions;
use continuum_frame::FrameView;
use frame_graph::{Backend, Batch, Channels, Input};

use continuum_pass::fit::{Fit, FitRefused, Fits, Fitting, Framed, Landed, One, Plan, Plane, Submission, Target};
use continuum_pass::{Hold, Queues, Ran, Refused};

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

/// Everything one batch touched, whole: the frame's hold, each view's plan, rows and destination, and beside each
/// fit the view it was made for, in the same order.
pub struct Made<D: Queues, H: Hold, K> {
    pub submission: Submission<D, H>,
    pub views: Vec<Viewed<K>>,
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
    batch: u64,
    outputs: O,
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
        Ok(Self { device, fit, regions, plans: Vec::new(), idle: Vec::new(), batch: 0, outputs })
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
        let released = self.idle.iter().map(Fitting::working_bytes).sum();
        self.idle.clear();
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
}

impl<D: Queues, H: Hold, K: Send + 'static, L: Arrives<D, H, K>> Landed<D, H> for Landing<L, K> {
    fn landed(self, submission: Submission<D, H>, ran: Result<Ran, Refused>) {
        let Self { arrives, views } = self;
        arrives.arrived(Made { submission, views }, ran);
    }
}

impl<D, O, K, T> Backend<K, Infallible, T> for Views<D, O>
where
    D: Queues + Fits,
    K: Fitted,
    T: Source,
    O: Outputs<D, T::Hold, K>,
{
    type Ticket = Queued;
    type Error = Unrun<O::Refused>;

    fn submit(&mut self, batch: &Batch<'_, K, Infallible>, mut inputs: impl Iterator<Item = Input<T>>) -> Result<Queued, Self::Error> {
        let made = self.queue(batch, (inputs.next(), inputs.next()));
        self.turn();
        made
    }
}

impl<D: Queues + Fits, O> Views<D, O> {
    fn queue<K: Fitted, T: Source>(&mut self, batch: &Batch<'_, K, Infallible>, inputs: (Option<Input<T>>, Option<Input<T>>)) -> Result<Queued, Unrun<O::Refused>>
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
        // a few descriptors per batch (one per distinct view), beside a device round trip
        let (mut fits, mut views) = (Vec::with_capacity(batch.views.len()), Vec::with_capacity(batch.views.len()));
        for view in batch.views {
            let framed = Framed::of(&view.input.surface, source.planes(), view.input.region)?;
            let wanted = match view.channels {
                Channels::Luma => Wanted::Luma(view.input.size),
                Channels::Color => Wanted::Colour(view.output.target(view.input.size)),
            };
            let plan = self.plan(framed, wanted)?;
            let fitting = self.rows(&plan)?;
            let viewed = Viewed { key: view.output, view: view.input, channels: view.channels };
            let into = match self.outputs.lease(viewed, plan.leased_bytes()) {
                Ok(into) => into,
                Err(refused) => {
                    self.idle.push(fitting);
                    self.idle.extend(fits.drain(..).map(|one: One<D>| one.fitting));
                    return Err(Unrun::Lease(refused));
                }
            };
            fits.push(One { fitting, into });
            views.push(viewed);
        }
        let queued = Queued { views: fits.len() };
        let landing = Landing { arrives: self.outputs.landing(), views };
        match self.fit.queue(&self.device, Submission { source: source.hold(), fits }, landing) {
            Ok(()) => Ok(queued),
            Err(unqueued) => {
                let unqueued = *unqueued;
                self.idle.extend(unqueued.submission.fits.into_iter().map(|one| one.fitting));
                Err(Unrun::Fit(unqueued.refused))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_pass::fit::proof::{self, Ringed, CASES};
    use continuum_pass::Cpu;
    use continuum_blocks::fixtures::Pages;
    use continuum_blocks::TierKind;
    use frame_graph::{FrameGraph, Pipeline, Request, Scale};
    use std::sync::mpsc::{channel, Receiver, Sender};

    const PAGES: Pages = Pages(TierKind::Unified);

    /// An output key: the proof case whose projector reads it.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Projector(usize);

    impl Fitted for Projector {
        fn target(&self, (width, height): (NonZeroU32, NonZeroU32)) -> Target {
            let case = &CASES[self.0];
            Target { width, height, channels: case.channels, filter: case.filter, norm: case.norm }
        }
    }

    /// A held proof frame and where its planes lie.
    struct Shot {
        hold: Ringed,
        planes: [Plane; 3],
        given: usize,
    }

    impl Source for Shot {
        type Hold = Ringed;
        fn planes(&self) -> &[Plane] {
            &self.planes[..self.given]
        }
        fn hold(self) -> Ringed {
            self.hold
        }
    }

    type Back<D> = (Made<D, Ringed, Projector>, Result<Ran, Refused>);

    struct Told<D: Queues>(Sender<Back<D>>);

    impl<D: Queues> Arrives<D, Ringed, Projector> for Told<D> {
        fn arrived(self, made: Made<D, Ringed, Projector>, ran: Result<Ran, Refused>) {
            // nobody waiting is a test that already failed; the submission is released here either way
            drop(self.0.send((made, ran)));
        }
    }

    /// Why the stand-in owner leased no destination.
    #[derive(Debug, thiserror::Error)]
    enum Unleased {
        #[error("the stand-in owner has no destination left")]
        Spent,
        #[error(transparent)]
        Owner(#[from] proof::Unproven),
    }

    /// Destinations from the device's stand-in owner (`proof::Queued`), with the number leased; `refuse` stands in
    /// for an owner with none left.
    struct Pool<D: proof::Queued> {
        owner: D,
        tell: Sender<Back<D>>,
        leased: usize,
        /// What each lease was told it holds, in the order asked.
        told: Vec<Channels>,
        refuse: bool,
    }

    impl<D: proof::Queued> Outputs<D, Ringed, Projector> for Pool<D> {
        type Landing = Told<D>;
        type Refused = Unleased;
        fn lease(&mut self, viewed: Viewed<Projector>, bytes: usize) -> Result<D::Permit, Unleased> {
            if self.refuse {
                return Err(Unleased::Spent);
            }
            self.leased += 1;
            self.told.push(viewed.channels);
            Ok(self.owner.permit(&PAGES, bytes)?)
        }
        fn landing(&mut self) -> Told<D> {
            let tell = Sender::clone(&self.tell);
            Told(tell)
        }
    }

    /// A backend on the device `make` gives, its destinations owned by a second handle to the same device.
    fn views_on<D: proof::Queued>(make: fn() -> Result<D, Refused>, refuse: bool) -> (Views<D, Pool<D>>, Receiver<Back<D>>) {
        let (tell, told) = channel();
        let (Ok(device), Ok(owner)) = (make(), make()) else { panic!("test: this node has the device it was built for") };
        match Views::new(device, Arc::new(PAGES), Pool { owner, tell, leased: 0, told: Vec::new(), refuse }) {
            Ok(views) => (views, told),
            Err(refused) => panic!("test: the device fits: {refused}"),
        }
    }

    fn views(refuse: bool) -> (Views<Cpu, Pool<Cpu>>, Receiver<Back<Cpu>>) {
        views_on(|| Ok(Cpu), refuse)
    }

    /// `case`'s frame held in a ring, its surface, and the request that asks for the case's own part and size.
    fn shot(case_at: usize) -> (Shot, continuum_frame::SurfaceDesc, Request<Projector>) {
        let case = &CASES[case_at];
        let (Ok((framed, target)), Ok(frame)) = (case.layout(), case.frame(&PAGES)) else { panic!("test: the case lays out") };
        let Ok(hold) = proof::ringed(&PAGES, &frame, 4160) else { panic!("test: the ring holds the frame") };
        let mut planes = [Plane { offset: 0, stride: NonZeroU32::MIN }; 3];
        let mut given = 0;
        for plane in framed.planes().into_iter().flatten() {
            planes[given] = plane;
            given += 1;
        }
        let mut surface = proof::surface(framed.size, case.pixels);
        surface.rotation = framed.rotation;
        let request = Request { region: framed.part, scale: Scale::Requested(target.width, target.height), channels: Channels::Color, output: Projector(case_at) };
        (Shot { hold, planes, given }, surface, request)
    }

    // what this catches: the views of one capture going to the device one submission each, a view two readers share
    // being fitted twice, or a batched fit writing another view's rows or destination. Three readers (two asking for
    // the same view, one for a thumbnail of the whole frame) must be ONE landing of TWO fits, each equal float for
    // float to the same fit run alone on the reference device. Run on every device this node was built with: the
    // reference, where a submission is the caller's own work, and a GPU, where it lands on another thread.
    #[test]
    fn the_views_of_a_capture_are_one_submission_and_each_equals_its_fit_alone() {
        one_submission_on::<Cpu>(|| Ok(Cpu));
        #[cfg(feature = "metal")]
        one_submission_on(continuum_pass::Metal::system);
    }

    fn one_submission_on<D: proof::Queued>(make: fn() -> Result<D, Refused>) {
        let (shot, surface, part) = shot(6); // an odd part of an odd three-plane frame
        let small = Request { region: continuum_frame::Region::WHOLE, scale: Scale::Requested(part_size(28), part_size(28)), ..part };
        let (close, wide) = (Pipeline::new(part), Pipeline::new(small));
        let (mut backend, told) = views_on(make, false);
        let mut graph: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let mut ports = [None; 3];
        let batch = graph.plan(surface, [(0, &close), (1, &close), (2, &wide)], |reader: usize, port| ports[reader] = Some(port));
        assert_eq!((batch.views.len(), ports[0], ports[0] == ports[1], ports[1] == ports[2]), (2, Some(frame_graph::Port::View(0)), true, false));
        let tile = frame_graph::Tile { bounds: continuum_frame::Region::WHOLE, source: shot };
        let Ok(Some(queued)) = batch.submit(&mut backend, [tile]) else { panic!("test: the batch queues") };
        assert_eq!((queued, backend.outputs().leased), (Queued { views: 2 }, 2));
        let Ok((made, ran)) = told.recv() else { panic!("test: the submission lands") };
        assert!(ran.is_ok() && told.try_recv().is_err(), "one landing: {ran:?}");
        let Made { submission, views } = made;
        assert_eq!(views.len(), submission.fits.len());
        let Ok(alone) = Cpu.fit() else { panic!("test: the reference device fits") };
        let Ok(frame) = CASES[6].frame(&PAGES) else { panic!("test: the case's frame") };
        let (planes, given) = tile_planes(6);
        for (One { fitting, into }, Viewed { key, view, channels }) in submission.fits.iter().zip(&views) {
            assert_eq!(*channels, Channels::Color);
            let Ok(framed) = Framed::of(&view.surface, &planes[..given], view.region) else { panic!("test: the view lays out") };
            let Ok(mut by_itself) = Fitting::new(&PAGES, framed, key.target(view.size)) else { panic!("test: the view plans") };
            let Ok(mut reference) = PAGES.region(by_itself.fitted_bytes()) else { panic!("test: a page") };
            assert!(alone.run(&Cpu, &frame, &mut by_itself, &mut reference).is_ok());
            let len = fitting.fitted_bytes();
            let (batched, alone) = (D::floats(into, len), <Cpu as proof::Queued>::floats(&reference, len));
            let differing = batched.iter().zip(&alone).filter(|(batched, alone)| batched != alone).count();
            assert_eq!((differing, batched.len(), len), (0, alone.len(), by_itself.fitted_bytes()), "view {view:?}");
        }
    }

    fn part_size(side: u32) -> NonZeroU32 {
        NonZeroU32::new(side).unwrap_or(NonZeroU32::MIN) // a literal above zero
    }

    fn tile_planes(case_at: usize) -> ([Plane; 3], usize) {
        let (shot, ..) = shot(case_at);
        (shot.planes, shot.given)
    }

    // what this catches: a plan and its tables rebuilt, or working rows allocated again, for a view asked for on
    // every capture; and rows kept for a view nobody asks for any more.
    #[test]
    fn a_view_asked_every_capture_is_planned_once_and_its_rows_come_back() {
        let (mut backend, told) = views(false);
        let mut graph: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let mut capture = |backend: &mut Views<Cpu, Pool<Cpu>>, thumbnail: bool| {
            let (shot, surface, part) = shot(0);
            let asked = if thumbnail { Request { scale: Scale::Requested(part_size(28), part_size(28)), ..part } } else { part };
            let chain = Pipeline::new(asked);
            let batch = graph.plan(surface, [((), &chain)], |(), _| ());
            let tile = frame_graph::Tile { bounds: continuum_frame::Region::WHOLE, source: shot };
            assert!(matches!(batch.submit(backend, [tile]), Ok(Some(Queued { views: 1 }))));
            let Ok((made, _)) = told.try_recv() else { panic!("test: the capture lands") };
            for One { fitting, .. } in made.submission.fits {
                backend.reuse(fitting);
            }
            assert_eq!(backend.idle.len(), backend.plans.len(), "one set of rows per plan kept");
            backend.plans.last().map(|kept| Arc::as_ptr(&kept.plan))
        };
        let first = capture(&mut backend, false);
        for _ in 0..2 {
            assert_eq!((capture(&mut backend, false), backend.plans.len()), (first, 1), "the same plan, made once");
        }
        // the view changes: its plan is kept through the next batch, then goes with its rows
        let other = capture(&mut backend, true);
        assert_eq!((other != first, backend.plans.len()), (true, 2));
        assert_eq!((capture(&mut backend, true), backend.plans.len()), (other, 1));
    }

    // what this catches (Codex on #6760): working rows from a burst of overlapping submissions kept for good once
    // captures are serial again, and idle rows nobody can reclaim on a camera that has gone quiet. Three submissions
    // land together, then captures come one at a time, then the memory owner asks for relief.
    #[test]
    fn a_bursts_rows_go_when_captures_are_serial_and_idle_rows_are_the_owners_to_reclaim() {
        let (mut backend, told) = views(false);
        let mut graph: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let mut capture = |backend: &mut Views<Cpu, Pool<Cpu>>| {
            let (shot, surface, part) = shot(0);
            let chain = Pipeline::new(part);
            let batch = graph.plan(surface, [((), &chain)], |(), _| ());
            let tile = frame_graph::Tile { bounds: continuum_frame::Region::WHOLE, source: shot };
            assert!(matches!(batch.submit(backend, [tile]), Ok(Some(Queued { views: 1 }))));
            match told.try_recv() {
                Ok((made, _)) => made,
                Err(_) => panic!("test: the capture lands"),
            }
        };
        let burst = [capture(&mut backend), capture(&mut backend), capture(&mut backend)];
        let mut each = 0;
        for made in burst {
            for One { fitting, .. } in made.submission.fits {
                each = fitting.working_bytes();
                backend.reuse(fitting);
            }
        }
        assert_eq!(backend.idle.len(), 3, "the burst's three sets are back");
        for _ in 0..2 {
            for One { fitting, .. } in capture(&mut backend).submission.fits {
                backend.reuse(fitting);
            }
            assert!(backend.idle.len() <= 2, "serial captures keep the one set a batch takes and the one in flight: {}", backend.idle.len());
        }
        let late = capture(&mut backend);
        let kept = backend.idle.len();
        assert_eq!((backend.relieve(), backend.idle.len(), backend.plans.len()), (kept * each, 0, 0), "everything idle is released, by its size");
        for One { fitting, .. } in late.submission.fits {
            backend.reuse(fitting);
        }
        assert_eq!(backend.idle.len(), 0, "rows that were in flight at the relief are dropped when they come back");
    }

    // what this catches: a luma view refused or sent to the device on its own; a luma and a colour view of the SAME
    // key, part and size taken for one view, or told apart only by their order or their byte count, so an owner
    // files luma bytes as a projector's floats; and a luma plane whose pixel count is no whole number of words
    // losing its last bytes. One camera frame, two readers asking for the same 37x53 of it under one key, one in
    // colour and one in luma: ONE landing of two fits, each lease told what it holds, the colour view equal to its
    // fit alone and every one of the luma view's 1,961 bytes equal to the reference device's (which are the CPU
    // reduction's, `continuum_pass::luma::tests`). On every device this node was built with.
    #[test]
    fn a_luma_and_a_colour_view_of_one_key_part_and_size_arrive_as_two_typed_outputs() {
        typed_on::<Cpu>(|| Ok(Cpu));
        #[cfg(feature = "metal")]
        typed_on(continuum_pass::Metal::system);
    }

    fn typed_on<D: proof::Queued>(make: fn() -> Result<D, Refused>) {
        let case_at = 5; // a camera frame: limited-range luma, chroma beside it in one plane
        let (shot, surface, part) = shot(case_at);
        let to = (part_size(37), part_size(53));
        let colour = Request { region: continuum_frame::Region::WHOLE, scale: Scale::Requested(to.0, to.1), ..part };
        let (in_colour, in_luma) = (Pipeline::new(colour), Pipeline::new(Request { channels: Channels::Luma, ..colour }));
        let (mut backend, told) = views_on(make, false);
        let mut graph: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let mut ports = [None; 2];
        let batch = graph.plan(surface, [(0, &in_luma), (1, &in_colour)], |reader: usize, port| ports[reader] = Some(port));
        assert!(ports[0].is_some() && ports[0] != ports[1], "the same key, part and size in luma and in colour are two views");
        let tile = frame_graph::Tile { bounds: continuum_frame::Region::WHOLE, source: shot };
        let Ok(Some(queued)) = batch.submit(&mut backend, [tile]) else { panic!("test: the batch queues") };
        assert_eq!(queued, Queued { views: 2 });
        let Ok((Made { submission, views }, ran)) = told.recv() else { panic!("test: the submission lands") };
        assert!(ran.is_ok() && told.try_recv().is_err(), "one landing: {ran:?}");
        assert!(backend.outputs().told.iter().eq(views.iter().map(|viewed| &viewed.channels)), "each lease is told what its view holds");
        let of = |channels: Channels| {
            let mut found = submission.fits.iter().zip(&views).filter(|(_, viewed)| viewed.channels == channels);
            match (found.next(), found.next()) {
                (Some(only), None) => only,
                _ => panic!("test: exactly one {channels:?} view"),
            }
        };
        let ((luma, lit), (colour, coloured)) = (of(Channels::Luma), of(Channels::Color));
        assert_eq!((lit.key, lit.view), (coloured.key, coloured.view), "nothing but their channels tells the two apart");
        let Ok(Some(proof::Luma { made: reference, .. })) = proof::luma_of(&Cpu, &PAGES, &CASES[case_at], to) else { panic!("test: the reference device's luma") };
        assert_eq!((luma.fitting.fitted_bytes(), reference.len() % 4), (37 * 53, 1), "one byte a pixel, and no whole number of words");
        assert!(D::bytes(&luma.into, reference.len()) == reference, "every byte of the luma view is the reference device's");
        let (planes, given) = tile_planes(case_at);
        let (Ok(framed), Ok(frame), Ok(alone)) = (Framed::of(&coloured.view.surface, &planes[..given], coloured.view.region), CASES[case_at].frame(&PAGES), Cpu.fit()) else {
            panic!("test: the colour view lays out")
        };
        let Ok(mut by_itself) = Fitting::new(&PAGES, framed, coloured.key.target(coloured.view.size)) else { panic!("test: the colour view plans") };
        let Ok(mut fitted) = PAGES.region(by_itself.fitted_bytes()) else { panic!("test: a page") };
        assert!(alone.run(&Cpu, &frame, &mut by_itself, &mut fitted).is_ok());
        let len = by_itself.fitted_bytes();
        assert_eq!((colour.fitting.fitted_bytes(), len), (len, 37 * 53 * 3 * 4));
        assert!(D::bytes(&colour.into, len) == <Cpu as proof::Queued>::bytes(&fitted, len), "the colour view is its fit alone");
    }

    // what this catches: a batch refused before any device work that keeps a destination, loses its rows, or tells a
    // landing; and the shapes this backend does not run yet being approximated instead of refused by name.
    #[test]
    fn a_batch_that_cannot_run_is_refused_whole_and_untold() {
        let (shot_a, surface, part) = shot(0);
        let chain = Pipeline::new(part);
        let mut graph: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let (mut backend, told) = views(true);
        let batch = graph.plan(surface, [((), &chain)], |(), _| ());
        let whole = |source| frame_graph::Tile { bounds: continuum_frame::Region::WHOLE, source };
        assert!(matches!(batch.submit(&mut backend, [whole(shot_a)]), Err(Unrun::Lease(Unleased::Spent))));
        assert_eq!(backend.idle.len(), 1, "the rows made for the refused view are kept for its next fit");
        backend.outputs().refuse = false;
        assert!(matches!(batch.submit(&mut backend, std::iter::empty::<frame_graph::Tile<Shot>>()), Err(Unrun::NoSource)));
        let Ok(half) = continuum_frame::Region::new(continuum_frame::Edges { left: 0.0, top: 0.0, right: 0.5, bottom: 1.0 }) else { panic!("test: a half") };
        assert!(matches!(batch.submit(&mut backend, [frame_graph::Tile { bounds: half, source: shot(0).0 }]), Err(Unrun::Tiles)));
        assert!(matches!(batch.submit(&mut backend, [whole(shot(0).0), whole(shot(0).0)]), Err(Unrun::Tiles)));
        let luma = Pipeline::new(Request { channels: Channels::Luma, ..part });
        let mut other: FrameGraph<Projector, Infallible> = FrameGraph::default();
        let batch = other.plan(surface, [((), &luma)], |(), _| ());
        assert!(matches!(batch.submit(&mut backend, [whole(shot(0).0)]), Err(Unrun::Fit(FitRefused::LumaOfPacked))), "a packed surface has no luma plane");
        assert!(told.try_recv().is_err(), "a refused batch tells no landing");
        assert_eq!(backend.outputs().leased, 0);
    }
}
