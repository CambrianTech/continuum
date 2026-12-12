//! Who is on the Core: binding a mind, retiring the previous one, her record and her footprint.

use super::*;

impl Driver<'_, '_> {
    /// Make `id` the active mind: the occupant moves out to the RAM tier first and is parked (or
    /// forgotten if she was a one-off), then her parked state comes back (or a new mind starts) into
    /// the sequence the occupant emptied. The Core's context is one sequence, whole to whoever is in it,
    /// so nobody moves in until the occupant is out: a switch is the active mind out, the next in.
    ///
    /// A retirement a refused copy-out left behind is finished first, so it is retried rather than
    /// skipped and the retiring mind is never staged while still in custody (Codex on #6140). A
    /// refused copy-out keeps the occupant's stream bound: the next mind waits, and the copy-out is
    /// retried at the start of the next turn.
    pub(super) fn switch_to(&mut self, id: PersonaId, one_off: bool) -> Result<(), TurnError> {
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
        let mut mind = match self.parked.remove(&id) {
            Some(parked) => parked,
            None => {
                let first = MindId { persona: id, epoch: Epoch(1) };
                let blocks = self.engine.blocks_for(first)?;
                let tenure = if one_off { Tenure::OneOff } else { Tenure::Resident };
                Mind::new(id, first.epoch, Parts { blocks, tokens: History::default(), genome: Basis::default(), learning: super::in_work::InWork::default(), decode: tenure })
            }
        };
        // a sequence free: she binds beside the active mind into the pool's free cells, and nobody moves out. A pool
        // without the cells for her rows refuses the bind (the fork's no_free_cell, nothing changed); until the block
        // layer owns that (slice b2, card "The block layer owns who is in the KV pool"), she then comes in by the
        // handoff below, exactly as when every stream was taken: the active mind out, her in.
        if self.engine.active().is_some() && self.bound() >= self.minds {
            continuum_base::probe!(class = "persona.engine.beside_full", persona = %id.0, bound = self.bound() as u64, minds = self.minds as u64,
                "every sequence of the pool is bound: the active mind goes out and she comes in");
        }
        if self.engine.active().is_some() && self.bound() < self.minds {
            match self.engine.bind_beside(mind) {
                Ok(()) => {
                    self.engine.swap_active(id)?;
                    return Ok(());
                }
                Err(refused) if refused.reason.no_room() => {
                    // loud: a mind who could not come in beside costs two copies on every switch from here on
                    continuum_base::probe!(class = "persona.engine.beside_refused", persona = %id.0, reason = %refused.reason,
                        bound = self.bound() as u64, minds = self.minds as u64, "the pool had no room to bind her beside: the active mind goes out and she comes in");
                    mind = refused.returned;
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
        // The active mind's cells alone may not hold her rows: minds beside then go out through `give_room`, one at a
        // time, until her blocks fit or nobody is left beside. Without it her bind was refused for want of cells on
        // every retry, forever (the M5 #7863, 2026-12-11 17:34-18:49Z: 75ece751 retried 2,145 times with zero acts).
        let mut mind = mind;
        loop {
            let refused = match self.engine.stage(mind) {
                Ok(()) => break,
                Err(refused) => refused,
            };
            let no_room = refused.reason.no_room();
            mind = refused.returned;
            let given = if no_room { self.give_room(id) } else { Ok(false) };
            match given {
                Ok(true) => {}
                Ok(false) => {
                    self.parked.insert(id, mind);
                    return Err(refused.reason.into());
                }
                Err(moving) => {
                    self.parked.insert(id, mind);
                    return Err(moving);
                }
            }
        }
        self.engine.settle()?;
        match self.engine.handoff() {
            Ok(_) | Err(HandoffError::CopyOut { .. }) => {}
            Err(refused) => return Err(refused.into()),
        }
        self.retire_previous()
    }

    /// The pool refused `stepping`'s step for want of cells: one mind bound beside her goes out to RAM through the one
    /// copy-out path and is parked, as a switch parks a retired mind, and her step is asked again. `false` when no mind
    /// can go now (none beside, a retirement or a decode in flight): her turn is refused as before. A mind's window is
    /// her address space and the pool only decides who is resident; nothing gave room before, so once the bound
    /// minds' contexts filled the pool every step was refused (the M5, 2026-12-11 09:51Z on: 1,048,569 of 1,048,576
    /// cells held by seven minds, 405 decodes refused in 15 minutes and no resident turn). Until the block layer owns
    /// residency (card f3f7b030, slice b2) the mind beside who goes is the first the engine lists.
    pub(super) fn give_room(&mut self, stepping: PersonaId) -> Result<bool, TurnError> {
        if self.engine.retiring().is_some() || !self.engine.decode_landed() {
            return Ok(false);
        }
        let Some(out) = self.engine.beside().find(|&id| id != stepping) else { return Ok(false) };
        self.engine.unbind_beside(out)?;
        continuum_base::probe!(class = "persona.engine.room_given", persona = %stepping.0, out = %out.0, bound = self.bound() as u64,
            minds = self.minds as u64, "the pool had no cells for her step: a mind beside went out to RAM and her step runs again");
        self.retire_previous()?;
        Ok(true)
    }

    /// How many minds are bound now: the active one and those beside her, each a sequence of the pool.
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

    /// A one-off whose turn is over and who is still bound beside leaves the pool, one a switch (a retirement is one at
    /// a time): she goes out through the one copy-out path and is dropped where it lands (`retire_previous`), and her
    /// sequence is a resident's again. Nothing unbound her before, so every one-off kept a sequence for the life of
    /// the engine: on the M5 (2026-12-11 02:08-02:28Z) 35 one-offs filled the pool's 20 sequences in 16 minutes, and
    /// from then every switch between residents was the handoff, a 632 MB copy each way (7,946 `engine.swap` by Copy,
    /// 3,963 `persona.engine.beside_full`).
    fn release_finished_one_off(&mut self) -> Result<(), TurnError> {
        if self.engine.retiring().is_some() || !self.engine.decode_landed() {
            return Ok(());
        }
        let beside: Vec<PersonaId> = self.engine.beside().collect();
        let finished = beside.into_iter().find(|id| !self.live_one_offs.contains(id) && self.engine.bound_mut(*id).is_some_and(|her| !resident(her)));
        let Some(finished) = finished else { return Ok(()) };
        self.engine.unbind_beside(finished)?;
        continuum_base::probe!(class = "persona.engine.one_off_left", persona = %finished.0, bound = self.bound() as u64, minds = self.minds as u64,
            "a finished one-off left the pool: her sequence is free");
        self.retire_previous()
    }

    /// A paused one-off keeps her blocks until she finishes, just like a paused resident.
    pub(super) fn retire_previous(&mut self) -> Result<(), TurnError> {
        let Some(previous) = self.engine.finish_retirement()? else { return Ok(()) };
        if resident(&previous) || self.live_one_offs.contains(&previous.id()) {
            self.parked.insert(previous.id(), previous);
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
