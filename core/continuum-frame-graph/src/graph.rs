//! Build a reusable chain when demand changes. Resolve only due chains on capture.
//! The graph describes dependencies. The backend can fuse steps, dispatch independent
//! branches concurrently, and retire leases on its own completion signals.

use crate::{Planner, Request, View};
use continuum_frame::SurfaceDesc;

/// A recipe stored with a subscription. Filter descriptors must include all
/// parameters affecting the result. Only deterministic shared operations belong here.
pub struct Pipeline<K, F> {
    source: Request<K>,
    filters: Vec<F>,
}

impl<K, F> Pipeline<K, F> {
    pub fn new(source: Request<K>) -> Self {
        Self {
            source,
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

/// A single application of a filter to a specific predecessor.
#[derive(Debug)]
pub struct Step<F> {
    pub input: Port,
    pub filter: F,
}

/// Each step reads a view or an earlier step. No branch requires a CPU wait.
/// Each emitted reader port refers to one of these two slices.
pub struct Batch<'a, K, F> {
    pub views: &'a [View<K>],
    pub steps: &'a [Step<F>],
}

/// One producer's reusable descriptor storage. Rebuild for each capture so
/// removed subscriptions and expired frames never carry work forward.
pub struct FrameGraph<K, F> {
    planner: Planner<K>,
    steps: Vec<Step<F>>,
}

impl<K, F> Default for FrameGraph<K, F> {
    fn default() -> Self {
        Self {
            planner: Planner::default(),
            steps: Vec::new(),
        }
    }
}

impl<K: Copy + Eq, F: Copy + Eq> FrameGraph<K, F> {
    /// Supply authorized readers of a single publication and sharing domain.
    /// Schedule the returned batch once. Delivery still checks each subscriber.
    pub fn plan<'a, R>(
        &mut self,
        source: SurfaceDesc,
        due: impl IntoIterator<Item = (R, &'a Pipeline<K, F>)>,
        mut bind: impl FnMut(R, Port),
    ) -> Batch<'_, K, F>
    where
        K: 'a,
        F: 'a,
    {
        let steps = &mut self.steps;
        steps.clear();
        let roots = due
            .into_iter()
            .map(|(reader, chain)| ((reader, chain.filters.as_slice()), chain.source));
        let views = self.planner.plan(source, roots, |(reader, filters), slot| {
            let mut input = Port::View(slot);
            for &filter in filters {
                let existing = steps
                    .iter()
                    .position(|step| step.input == input && step.filter == filter);
                let index = match existing {
                    Some(index) => index,
                    None => {
                        let index = steps.len();
                        steps.push(Step { input, filter });
                        index
                    }
                };
                input = Port::Filter(index);
            }
            bind(reader, input);
        });
        Batch { views, steps }
    }
}
