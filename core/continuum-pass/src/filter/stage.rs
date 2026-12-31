//! A compiled filter with the parameters it runs with, behind one face a graph can hold: a [`Stage`].
//!
//! A graph keeps many filters of many types in one list, so the face is object-safe and parameters cross it as
//! bytes (the same bytes a C caller passes). A stage never changes: new parameters make a new stage over the same
//! compiled filter ([`Stage::tuned`]), so a submission that holds a stage holds the exact parameters it was begun
//! with until it lands, and two stages are the same run only when they are the same stage.
//!
//! A device takes only the filters whose kernel has a source for it. An open filter's body is a CPU source and
//! nothing else, so staging one on a GPU does not compile: there is no read back to the CPU to take by accident.

use std::sync::Arc;

use super::{Body, Filter, Filtered, Port};
use crate::{Device, Grid, Kernel, On, Refused, Slot, Step};

/// One filter of a graph, compiled for `D`, with its parameters.
pub trait Stage<D: Device>: Send + Sync + 'static {
    /// Its stable name and revision: what a registry resolves and a cache keys by.
    fn name(&self) -> &'static str;
    fn revision(&self) -> u32;
    /// Its inputs, in port order, and the bytes it writes to a cell.
    fn inputs(&self) -> &'static [Port];
    fn output_channels(&self) -> u32;
    /// The same compiled filter with other parameters: the filter's own parameter bytes, whole, at any alignment.
    fn tuned(&self, params: &[u8]) -> Result<Arc<dyn Stage<D>>, Refused>;
    /// One run over `grid`: `slots` are its inputs in port order, then its output.
    fn step<'a>(&'a self, slots: &'a [Slot], grid: Grid) -> Result<Step<'a, D>, Refused>;
}

/// A filter compiled for a device, and one set of its parameters.
pub struct Tuned<F: Filter, D: Device> {
    filtered: Arc<Filtered<F, D>>,
    params: F::Params,
}

impl<F: Filter, D: Device> Tuned<F, D> {
    pub fn new(filtered: Arc<Filtered<F, D>>, params: F::Params) -> Self {
        Self { filtered, params }
    }
}

impl<F, D> Stage<D> for Tuned<F, D>
where
    F: Filter + Send + Sync,
    F::Params: Send + Sync,
    D: Device,
    D::Compiled: Send + Sync,
    Body<F>: On<D> + Kernel<Params = F::Params>,
{
    fn name(&self) -> &'static str {
        F::NAME
    }

    fn revision(&self) -> u32 {
        F::REVISION
    }

    fn inputs(&self) -> &'static [Port] {
        F::INPUTS
    }

    fn output_channels(&self) -> u32 {
        F::OUTPUT_CHANNELS
    }

    fn tuned(&self, params: &[u8]) -> Result<Arc<dyn Stage<D>>, Refused> {
        let params = bytemuck::try_pod_read_unaligned(params).map_err(|_| Refused::Malformed { kernel: F::NAME })?;
        Ok(Arc::new(Self { filtered: Arc::clone(&self.filtered), params }))
    }

    fn step<'a>(&'a self, slots: &'a [Slot], grid: Grid) -> Result<Step<'a, D>, Refused> {
        self.filtered.pass.step(slots, &self.params, grid)
    }
}
