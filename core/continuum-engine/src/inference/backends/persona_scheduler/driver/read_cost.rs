//! The driver says what the lane measured a read and a write to cost (inference/read_cost.rs).

use std::sync::Arc;

use crate::inference::read_cost::ReadCost;

impl super::Driver<'_, '_> {
    /// Publish the lane's measured read and write cost, latest wins. Called when a prefill lands and when a turn
    /// ends, never per step: building the bands is paid here, a few times a turn.
    pub(super) fn say_read_cost(&self) {
        let Some((read, write)) = self.lane.read_cost() else { return };
        let (said, model) = &self.read_cost;
        continuum_base::probe!(class = "persona.engine.read_cost", steps = read.steps, bands = read.bands.len() as u64, shallowest = read.shallowest,
            deepest = read.deepest, write_us = ?write.map(|token| token.as_micros()), "the lane's measured read cost by depth and write cost, as published");
        said.send_replace(Some(Arc::new(ReadCost { model: Arc::clone(model), read, write })));
    }
}
