//! Who is on the Core: binding a mind, retiring the previous one, her record and her footprint.

use super::*;
use continuum_persona_llama::kv_pager::KvAct;

impl Driver<'_, '_> {
    /// Switch a bound stream in place. When full, release a quiet neighbour if
    /// the turn queue identified one. Otherwise hand off the active sequence.
    ///
    /// A retirement a refused copy-out left behind is finished first, so it is retried rather than
    /// skipped and the retiring mind is never staged while still in custody (Codex on #6140). A
    /// refused copy-out keeps the occupant's stream bound: the next mind waits, and the copy-out is
    /// retried at the start of the next turn.
    pub(super) fn switch_to(&mut self, id: PersonaId, one_off: bool, quiet: Option<PersonaId>) -> Result<(), TurnError> {
        self.retire_previous()?;
        self.release_finished_one_off()?;
        if self.engine.active() == Some(id) {
            return Ok(());
        }
        // bound beside already: she becomes the active mind with nothing moved (her stream is hers)
        if self.engine.beside().any(|bound| bound == id) {
            self.engine.swap_active(id)?;
            return Ok(());
        }
        // A finished one-off may already have made space. Complete any copy-out
        // before removing the incoming state so refusal leaves it in custody.
        if let Some(leaving) = quiet.filter(|_| self.bound() >= self.streams) {
            self.retire_beside(leaving)?;
            self.retire_previous()?;
            continuum_base::probe!(class = "persona.engine.quiet_left", persona = %leaving.0, coming = %id.0,
                "a quiet neighbour made room for another runnable stream");
        }
        let mind = match self.parked.remove(&id) {
            Some(parked) => parked,
            None => {
                let first = MindId { persona: id, epoch: Epoch(1) };
                let blocks = self.engine.blocks_for(first)?;
                let tenure = if one_off { Tenure::OneOff } else { Tenure::Resident };
                Mind::new(id, first.epoch, Parts { blocks, tokens: History::default(), genome: Basis::default(), learning: (), decode: tenure })
            }
        };
        // a stream free: she binds beside the active mind into it (her storage paged in: a table entry, no byte moved),
        // and nobody moves out; every stream taken, the active mind goes out and she comes in by the handoff below
        // a pool of streams filled (one-offs holding sequences, 2026-12-11); one stream is the handoff by design, and
        // probing each of its switches filled the probe file in minutes (13,450 rows on the M5 2026-12-12, so each
        // file rotated before a fault could be read back)
        if self.engine.active().is_some() && self.streams > 1 && self.bound() >= self.streams {
            continuum_base::probe!(class = "persona.engine.beside_full", persona = %id.0, bound = self.bound() as u64, streams = self.streams as u64,
                "every stream is bound: the active mind goes out and she comes in");
        }
        if self.engine.active().is_some() && self.bound() < self.streams {
            match self.engine.bind_beside(mind) {
                Ok(()) => {
                    self.tell_pager(KvAct::Bound(id));
                    self.engine.swap_active(id)?;
                    return Ok(());
                }
                Err(refused) => {
                    self.parked.insert(refused.returned.id(), refused.returned);
                    return Err(refused.reason.into());
                }
            }
        }
        if self.engine.active().is_some() {
            // her unit is out of the parked minds now: every refusal below parks her again, so a switch that cannot
            // finish never drops a waiting mind's state (Codex on 8aab69b666)
            match self.engine.retire_active() {
                Ok(_) | Err(HandoffError::CopyOut { .. }) => {}
                Err(refused) => {
                    self.parked.insert(id, mind);
                    return Err(refused.into());
                }
            }
            if let Err(refused) = self.retire_previous() {
                self.parked.insert(id, mind);
                return Err(refused);
            }
        }
        if let Err(refused) = self.engine.stage(mind) {
            self.parked.insert(id, refused.returned);
            return Err(refused.reason.into());
        }
        self.engine.settle()?;
        match self.engine.handoff() {
            Ok(_) | Err(HandoffError::CopyOut { .. }) => {}
            Err(refused) => return Err(refused.into()),
        }
        self.tell_pager(KvAct::Bound(id));
        self.retire_previous()
    }

    /// How many minds are bound now: the active one and those beside her, each on a stream of her own.
    pub(super) fn bound(&self) -> usize {
        usize::from(self.engine.active().is_some()) + self.engine.beside().count()
    }

    /// Whether `id` is bound, active or beside: a step of hers moves nothing.
    pub(super) fn is_bound(&self, id: PersonaId) -> bool {
        self.engine.active() == Some(id) || self.engine.beside().any(|bound| bound == id)
    }

    /// Every move of a mind's blocks since the last call: the lane hears what it copied (her switch is priced at the
    /// bytes it moves), and the record stage says it on `engine/swap`.
    pub(super) fn record_swaps(&mut self) {
        for swapped in self.engine.take_swaps() {
            let out = matches!(swapped.tag.direction, continuum_persona_engine::residency::Direction::Out);
            self.lane.observe(Observation::Moved { mind: swapped.tag.mind.persona, out, kv: swapped.traffic.kv_bytes, rs: swapped.traffic.rs_bytes });
            self.record.send(record::Fact::Swap(swapped));
        }
    }

    /// Report that `turn` reached `at`; its record stage writes it.
    pub(super) fn transition(&mut self, turn: &Turn, at: transition::At) {
        self.record.send(record::Fact::Transition(transition::Transition { request: turn.req.request, persona: turn.id.0, one_off: turn.one_off, at }));
    }

    pub(super) fn finish_one_off(&mut self, turn: &Turn) {
        if turn.one_off {
            self.parked.remove(&turn.id);
            self.live_one_offs.remove(&turn.id);
            self.lane.observe(Observation::Left { mind: turn.id });
        }
    }

    /// A one-off whose turn is over and who is still bound beside leaves her stream, one a switch (a retirement is one at
    /// a time): she goes out through the one copy-out path and is dropped where it lands (`retire_previous`), and her
    /// sequence is a resident's again. Nothing unbound her before, so every one-off kept a sequence for the life of
    /// the engine: on the M5 (2026-12-11 02:08-02:28Z) 35 one-offs filled the pool's 20 sequences in 16 minutes, and
    /// from then every switch between residents was the handoff, a 632 MB copy each way (7,946 `engine.swap` by Copy,
    /// 3,963 `persona.engine.beside_full`).
    fn release_finished_one_off(&mut self) -> Result<(), TurnError> {
        if self.engine.retiring().is_some() || !self.engine.decode_landed() {
            return Ok(());
        }
        let finished = self.engine.units().filter(|her| self.engine.beside().any(|id| id == her.id())).find(|her| !self.live_one_offs.contains(&her.id()) && !resident(her)).map(|her| her.id());
        let Some(finished) = finished else { return Ok(()) };
        self.engine.unbind_beside(finished)?;
        continuum_base::probe!(class = "persona.engine.one_off_left", persona = %finished.0, bound = self.bound() as u64, streams = self.streams as u64,
            "a finished one-off left her stream: it is free");
        self.retire_previous()
    }

    /// A paused one-off keeps her blocks until she finishes, just like a paused resident.
    pub(super) fn retire_previous(&mut self) -> Result<(), TurnError> {
        let Some(previous) = self.engine.finish_retirement()? else { return Ok(()) };
        if resident(&previous) || self.live_one_offs.contains(&previous.id()) {
            self.parked_for_pager(&previous);
            self.parked.insert(previous.id(), previous);
        } else {
            self.tell_pager(KvAct::Left(previous.id())); // a finished one-off: dropped here, bound no longer
        }
        Ok(())
    }

    /// Update the active mind's own record (what her blocks now hold).
    pub(super) fn record(&mut self, change: impl FnOnce(&mut Parts)) -> Result<(), TurnError> {
        change(self.engine.active_mut().ok_or(TurnError::NoneActive)?.parts_mut());
        Ok(())
    }

    /// Attribute what the active mind holds to her in the footprint registry: her own footprint
    /// (tokens, checkpoint) and her blocks in the context, each asked of its owner (one-offs are not
    /// attributed).
    pub(super) fn report_footprint(&mut self, id: PersonaId, one_off: bool) {
        if one_off {
            return;
        }
        let Some(her) = self.engine.active_mut().filter(|her| her.id() == id) else { return };
        let (mind, own) = (MindId { persona: id, epoch: her.epoch() }, her.parts().tokens.held());
        let blocks = Bound { tier: self.engine.tier(), mind }.held();
        if blocks == Held::NOTHING {
            return;
        }
        let bytes = (blocks + own).total();
        footprint_registry::global().report_authoritative(FootprintKey::for_persona(id.0, ResourceType::KvCache, Residency::Active), bytes);
        // her blocks' bytes for the lane; which of them are cold the block layer does not report yet
        self.lane.observe(Observation::Resident { mind: id, kv_bytes: bytes as u64, cold_bytes: Measured::Unmeasured });
    }
}
