//! Build a reusable chain when demand changes. Resolve only due chains on capture.
//! The graph describes dependencies. The backend can fuse steps, dispatch independent
//! branches concurrently, and retire leases on its own completion signals.

use crate::{Planner, Request, View};
use continuum_frame::SurfaceDesc;
use std::sync::Arc;

/// A recipe stored with a subscription. Filter descriptors must include all
/// parameters affecting the result. Only deterministic shared operations belong here.
pub struct Pipeline<K, F> {
    root: Root<K, F>,
    filters: Vec<F>,
}

/// Where a chain starts: at a view of the capture, or at a filter of several chains.
enum Root<K, F> {
    View(Request<K>),
    Join(F, Vec<Arc<Pipeline<K, F>>>),
}

impl<K, F> Pipeline<K, F> {
    pub fn new(source: Request<K>) -> Self {
        Self {
            root: Root::View(source),
            filters: Vec::new(),
        }
    }

    /// A chain that starts at a filter of several chains (a blend, a mask), in
    /// the filter's own port order. A chain given to two joins, or twice to
    /// one, is planned once: equal work on equal inputs is one step.
    pub fn join(filter: F, inputs: impl IntoIterator<Item = Arc<Self>>) -> Self {
        Self {
            root: Root::Join(filter, inputs.into_iter().collect()),
            filters: Vec::new(),
        }
    }

    /// Append a filter at configuration time. An unfiltered view needs no filter storage.
    #[must_use]
    pub fn then(mut self, filter: F) -> Self {
        self.filters.push(filter);
        self
    }
}

/// A batch-local edge. Never use it as a cache key or a long-lived device handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    View(usize),
    Filter(usize),
}

/// Where one step's inputs lie in its plan's edge list. Never leaves this file: a reader gets [`Applied`].
#[derive(Clone, Copy, Debug)]
struct Step<F> {
    filter: F,
    at: usize,
    count: usize,
}

/// One application of a filter in a batch: what it reads, in the filter's port
/// order. Every port is a view or an EARLIER step of the same batch.
#[derive(Debug)]
pub struct Applied<'a, F> {
    pub filter: &'a F,
    pub inputs: &'a [Port],
}

/// Each step reads views or earlier steps. No branch requires a CPU wait.
/// Each emitted reader port refers to `views` or to a step by its position.
pub struct Batch<'a, K, F> {
    pub views: &'a [View<K>],
    steps: &'a [Step<F>],
    edges: &'a [Port],
}

impl<'a, K, F> Batch<'a, K, F> {
    /// The steps in the order they can run; `Port::Filter(n)` is the n-th.
    pub fn steps(&self) -> impl ExactSizeIterator<Item = Applied<'a, F>> + '_ {
        let (steps, edges) = (self.steps, self.edges);
        steps.iter().map(move |step| Applied { filter: &step.filter, inputs: &edges[step.at..step.at + step.count] })
    }

    /// The step a `Port::Filter(index)` of this batch names.
    pub fn step(&self, index: usize) -> Option<Applied<'a, F>> {
        let (steps, edges) = (self.steps, self.edges);
        let step = steps.get(index)?;
        Some(Applied { filter: &step.filter, inputs: &edges[step.at..step.at + step.count] })
    }
}

/// One producer's reusable descriptor storage. Rebuild for each capture so
/// removed subscriptions and expired frames never carry work forward.
pub struct FrameGraph<K, F> {
    planner: Planner<K>,
    steps: Vec<Step<F>>,
    edges: Vec<Port>,
    pub(crate) leaves: Vec<Request<K>>,
    pub(crate) slots: Vec<usize>,
    joined: Vec<Port>,
    pub(crate) met: Vec<(usize, Option<Port>)>,
}

impl<K, F> Default for FrameGraph<K, F> {
    fn default() -> Self {
        Self {
            planner: Planner::default(),
            steps: Vec::new(),
            edges: Vec::new(),
            leaves: Vec::new(),
            slots: Vec::new(),
            joined: Vec::new(),
            met: Vec::new(),
        }
    }
}

/// The step that applies `filter` to the ports from `at` to the end of `edges`: an equal one already planned
/// (those edges are dropped again), or a new one.
fn step<F: Copy + Eq>(steps: &mut Vec<Step<F>>, edges: &mut Vec<Port>, at: usize, filter: F) -> Port {
    let count = edges.len() - at;
    let same = |step: &Step<F>| step.filter == filter && edges[step.at..step.at + step.count] == edges[at..];
    match steps.iter().position(same) {
        Some(index) => {
            edges.truncate(at);
            Port::Filter(index)
        }
        None => {
            steps.push(Step { filter, at, count });
            Port::Filter(steps.len() - 1)
        }
    }
}

/// One plan's growing descriptors and its scratch (reused, so no allocation per capture): where joins gather their
/// inputs, and every chain already met in this plan. A chain reached by several paths is walked ONCE: without that a
/// chain joined with itself n times deep is walked 2^n times before any step is shared (Codex on #6761).
struct Lowering<'a, F> {
    steps: &'a mut Vec<Step<F>>,
    edges: &'a mut Vec<Port>,
    joined: &'a mut Vec<Port>,
    met: &'a mut Vec<(usize, Option<Port>)>,
}

impl<K, F> Pipeline<K, F> {
    /// Which chain this is, for one plan: its address, valid while the plan borrows it.
    fn identity(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }
}

impl<K: Copy, F> Pipeline<K, F> {
    /// The views this plan's chains start from, each chain once, depth first: the order `lower` takes slots back in.
    fn leaves(&self, into: &mut Vec<Request<K>>, met: &mut Vec<(usize, Option<Port>)>) {
        let me = self.identity();
        if met.iter().any(|(chain, _)| *chain == me) {
            return;
        }
        met.push((me, None));
        match &self.root {
            Root::View(request) => into.push(*request),
            Root::Join(_, inputs) => inputs.iter().for_each(|chain| chain.leaves(into, met)),
        }
    }
}

impl<K, F: Copy + Eq> Pipeline<K, F> {
    fn lower(&self, slots: &mut impl Iterator<Item = usize>, to: &mut Lowering<'_, F>) -> Option<Port> {
        let me = self.identity();
        if let Some((_, port)) = to.met.iter().find(|(chain, _)| *chain == me) {
            return *port;
        }
        let mut port = match &self.root {
            Root::View(_) => Port::View(slots.next()?),
            Root::Join(filter, inputs) => {
                // Each input is lowered whole first, so its own edges are contiguous; then the join names them together.
                let base = to.joined.len();
                for chain in inputs {
                    let port = chain.lower(slots, to)?;
                    to.joined.push(port);
                }
                let at = to.edges.len();
                to.edges.extend(to.joined.drain(base..));
                step(to.steps, to.edges, at, *filter)
            }
        };
        for &filter in &self.filters {
            let at = to.edges.len();
            to.edges.push(port);
            port = step(to.steps, to.edges, at, filter);
        }
        to.met.push((me, Some(port)));
        Some(port)
    }
}

impl<K: Copy + Eq, F: Copy + Eq> FrameGraph<K, F> {
    /// Supply authorized readers of a single publication and sharing domain.
    /// Schedule the returned batch once. Delivery still checks each subscriber.
    /// The readers are walked twice (their views, then their steps), so `due` is a cheap clonable iterator.
    pub fn plan<'a, R>(
        &mut self,
        source: SurfaceDesc,
        due: impl IntoIterator<Item = (R, &'a Pipeline<K, F>)> + Clone,
        mut bind: impl FnMut(R, Port),
    ) -> Batch<'_, K, F>
    where
        K: 'a,
        F: 'a,
    {
        let Self { planner, steps, edges, leaves, slots, joined, met } = self;
        steps.clear();
        edges.clear();
        leaves.clear();
        slots.clear();
        joined.clear();
        met.clear();
        for (_, chain) in due.clone() {
            chain.leaves(leaves, met);
        }
        met.clear();
        let views = planner.plan(source, leaves.iter().map(|request| ((), *request)), |(), slot| slots.push(slot));
        let mut slots = slots.iter().copied();
        let mut to = Lowering { steps, edges, joined, met };
        for (reader, chain) in due {
            if let Some(port) = chain.lower(&mut slots, &mut to) {
                bind(reader, port);
            }
        }
        Batch { views, steps, edges }
    }
}
