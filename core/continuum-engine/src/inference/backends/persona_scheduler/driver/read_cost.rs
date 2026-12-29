//! The driver says what the lane measured a read and a write to cost (inference/read_cost.rs).

use std::sync::Arc;

use crate::inference::read_cost::ReadCost;

impl super::Driver<'_, '_> {
    /// Publish the lane's measured read and write cost, latest wins. Called when a prefill lands and when a turn
    /// ends, never per step: building the bands is paid here, a few times a turn.
    pub(super) fn say_read_cost(&self) {
        let Some((read, write)) = self.lane.read_cost() else { return };
        self.read_cost.send_replace(Some(Arc::new(ReadCost { read, write })));
    }
}
