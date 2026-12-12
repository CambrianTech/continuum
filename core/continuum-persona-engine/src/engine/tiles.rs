//! A shared pool's tiles, as the engine exposes them (UNIFIED-PAGING, "the pager makes room"; card f3f7b030 slice b2):
//! residency shrinks a bound mind by her oldest rows so another's step fits, and brings a mind's rows back before her
//! step. Moves only between steps: a decode on the device reads the rows a move would take.

use super::{BatchError, PersonaEngine};
use crate::persona::{Carries, PersonaId};
use crate::pipeline::Identified;
use crate::residency::Execute;

impl<U, T> PersonaEngine<U, T>
where
    U: Identified + Carries<T::Blocks>,
    T: Execute,
{
    /// Put `persona`'s rows below `below` out of the pool; the cells it freed.
    pub fn shrink(&mut self, persona: PersonaId, below: u32) -> Result<u32, BatchError> {
        self.landed_or()?;
        let unit = self.roles.bound_mut(persona).ok_or(BatchError::NotBound { persona })?;
        let mind = unit.mind();
        Ok(self.tier.shrink(mind, unit.blocks_mut(), below)?)
    }

    /// Bring `persona`'s rows out at or past `from` back into the pool.
    pub fn restore_rows(&mut self, persona: PersonaId, from: u32) -> Result<(), BatchError> {
        self.landed_or()?;
        let unit = self.roles.bound_mut(persona).ok_or(BatchError::NotBound { persona })?;
        let mind = unit.mind();
        Ok(self.tier.restore_rows(mind, unit.blocks_mut(), from)?)
    }

    /// The positions of `persona`'s out of the pool her next step needs back; `None` when all of her is in or she is not
    /// bound here.
    pub fn fault(&mut self, persona: PersonaId) -> Option<std::ops::Range<u32>> {
        let mind = self.roles.bound_mut(persona)?.mind();
        self.tier.fault(mind)
    }

    /// The pool's free cells, and the positions a bound mind holds in it.
    pub fn free_cells(&mut self) -> u32 {
        self.tier.free_cells()
    }

    pub fn held(&mut self, persona: PersonaId) -> Option<std::ops::Range<u32>> {
        let mind = self.roles.bound_mut(persona)?.mind();
        self.tier.held(mind)
    }
}
