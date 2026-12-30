//! A device that completes at once and watches its lent range: the CPU's kernels behind a range that says when the
//! borrow of it ended. What it proves of the queue's order holds for every device, since the order is the fit's.

use std::sync::{Arc, Mutex, PoisonError};

use continuum_blocks::Region;

use super::super::planes::{DownLuma, DownPlanes};
use super::super::{Across, Down};
use crate::{Cpu, Device, Lands, On, Queues, Ran, Refused, Scope, Step};

/// What happened to one submission, in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seen {
    /// The borrow of the lent range ended.
    LentReleased,
    /// Its landing was told.
    Landed,
}

/// The order of what a watched submission saw.
#[derive(Clone, Default)]
pub struct Order(Arc<Mutex<Vec<Seen>>>);

impl Order {
    pub fn saw(&self, seen: Seen) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).extend_from_slice(&[seen]); // unwrap_or_else: a poisoned log still holds what was seen
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).to_vec() // unwrap_or_else: a poisoned log still holds what was seen
    }
}

/// The CPU, lending ranges that record when they are let go and landing as soon as it is asked to finish.
pub struct Watched;

/// A lent range that says when its borrow ends.
pub struct WatchedLent<'a> {
    bytes: &'a mut [u8],
    order: &'a Order,
}

impl Drop for WatchedLent<'_> {
    fn drop(&mut self) {
        self.order.saw(Seen::LentReleased);
    }
}

/// A region of its owner's and the order its submission reports to.
pub struct WatchedPermit {
    pub region: Region,
    pub order: Order,
}

impl Device for Watched {
    type Source = <Cpu as Device>::Source;
    type Compiled = <Cpu as Device>::Compiled;
    type Lent<'a> = WatchedLent<'a>;

    fn lent_len(lent: &WatchedLent<'_>) -> usize {
        lent.bytes.len()
    }

    fn compile<K: On<Self>>(&self) -> Result<Self::Compiled, Refused> {
        Ok(K::SOURCE)
    }

    fn run(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused> {
        let mut lent: Vec<&mut [u8]> = scope.lent.iter_mut().map(|lent| &mut *lent.bytes).collect(); // cold: a proof's device
        let mut held: Vec<_> = scope.held.iter_mut().map(crate::Writable::borrow).collect(); // cold: a proof's device
        let mut on_cpu = Scope { shared: scope.shared, held: &mut held, lent: &mut lent };
        let steps: Vec<Step<'_, Cpu>> = (steps.iter())
            .map(|step| Step { kernel: step.kernel, compiled: step.compiled, binds: step.binds, slots: step.slots, params: step.params, grid: step.grid, told_grid: step.told_grid })
            .collect();
        Cpu.run(&mut on_cpu, &steps)
    }
}

impl On<Watched> for Across {
    const SOURCE: <Cpu as Device>::Source = <Across as On<Cpu>>::SOURCE;
}

impl On<Watched> for Down {
    const SOURCE: <Cpu as Device>::Source = <Down as On<Cpu>>::SOURCE;
}

impl On<Watched> for DownPlanes {
    const SOURCE: <Cpu as Device>::Source = <DownPlanes as On<Cpu>>::SOURCE;
}

impl On<Watched> for DownLuma {
    const SOURCE: <Cpu as Device>::Source = <DownLuma as On<Cpu>>::SOURCE;
}

impl Queues for Watched {
    type Permit = WatchedPermit;
    type Begun = Result<Ran, Refused>;

    fn lend(permit: &mut WatchedPermit) -> WatchedLent<'_> {
        WatchedLent { bytes: permit.region.as_mut_slice(), order: &permit.order }
    }

    unsafe fn begin(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Self::Begun, Refused> {
        Ok(self.run(scope, steps))
    }

    fn finish<L: Lands>(&self, begun: Self::Begun, landed: L) {
        landed.land(begun);
    }
}
