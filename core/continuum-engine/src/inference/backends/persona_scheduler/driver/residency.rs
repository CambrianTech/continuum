//! The memory owner's pass, once per submitted step: the parked minds handed to the tier's owner in the lane's order,
//! soonest needed first (continuum-persona-llama unified_tier/residency.rs). It runs while the step just submitted
//! computes, which reads only the minds bound to it, so a parked mind's pages are let go or brought back beside it and
//! never under it.

use continuum_persona_engine::persona::Carries;

use super::*;

impl Driver<'_, '_> {
    /// Let the parked minds the lane needs last go first, and bring the soonest back ahead of their binds.
    pub(super) fn keep_resident(&mut self) {
        let order = self.hosted.soonest(Instant::now(), &self.lane);
        // on the horizon by its order; a parked mind off it (her hosting ended) after every mind on it
        let rank = |id: PersonaId| {
            let at = order.iter().position(|soon| *soon == id);
            (at.is_none(), at)
        };
        let mut parked: Vec<(MindId, &mut Blocks)> =
            self.parked.values_mut().map(|mind| (MindId { persona: mind.id(), epoch: mind.epoch() }, mind.blocks_mut())).collect();
        parked.sort_by_key(|(mind, _)| rank(mind.persona));
        self.engine.tier().keep_resident(&mut parked, continuum_host::host_memory::read());
    }
}
