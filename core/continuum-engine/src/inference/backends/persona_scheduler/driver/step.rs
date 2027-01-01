//! One step of a turn: her checkpoints, a prefill chunk or a decoded token.

use super::*;
use continuum_sage::decide::cases::lane::{Member, Request, StepPhase};

impl Turn {
    /// Credit the confirmed device write before any later sampling or bookkeeping failure.
    pub(super) fn landed_rows(&mut self, rows: usize) {
        self.landed_at(rows, None);
    }

    /// The last visual segment supplies the next logical position directly from the walk.
    pub(super) fn landed_at(&mut self, rows: usize, next: Option<Pos>) {
        if let Some(member) = &mut self.spent.service {
            member.applied = rows as u64;
            member.expected = match next {
                Some(pos) => u64::from(pos.get()),
                None => member.at + member.applied,
            };
        }
    }

    /// Take the entry position before sampling, rollback or completion changes the turn.
    pub(super) fn entering(&mut self, bound: bool) {
        let (phase, at) = match self.phase {
            Phase::Waiting => return, // no native step before resume identifies the position
            Phase::Prefilling { pos } => (StepPhase::Prefill, pos),
            Phase::Decoding { pos, .. } => (StepPhase::Decode, usize::from(pos)),
        };
        self.spent.service = Some(Member {
            stream: self.id, request: Request(*self.req.request.as_uuid().as_bytes()), bound,
            phase, at: at as u64, expected: at as u64, applied: 0, emitted: 0,
            end: continuum_sage::decide::cases::lane::StepEnd::Continues,
        });
    }
}

use crate::inference::engine_time::Work;
use super::history::Keep;
use std::num::NonZeroU32;
use std::time::Duration;

impl Driver<'_, '_> {
    /// One frame for `turn`: bind her if another mind is bound, then one step (a prefill chunk, or
    /// one token).
    pub(super) fn step(&mut self, turn: &mut Turn) -> Result<Advanced, TurnError> {
        if turn.req.response_tx.is_closed() {
            return Err(TurnError::CallerReleased);
        }
        let gap = turn.ready_since.elapsed();
        turn.spent.longest_gap = turn.spent.longest_gap.max(gap);
        if turn.spent.first_step.is_none() {
            turn.spent.first_step = Some(turn.submitted.elapsed());
        }
        let from = self.engine.active();
        let switched = from != Some(turn.id);
        let newly_bound = switched && !self.is_bound(turn.id);
        if switched {
            let switching = Instant::now();
            self.switch_to(turn.id, turn.tenure())?;
            let took = switching.elapsed();
            self.record.send(record::Fact::Busy { started: switching, ended: switching + took, work: Work::Switch, tokens: 0, frame: self.lane.frame() });
            self.lane.observe(Observation::SwitchedIn { from, mind: turn.id, took }); // her switch's price; who holds the Core is the engine's
            turn.spent.switch += took;
            turn.spent.switches += 1;
            self.hosted.say(switching + took, &self.lane); // the Core changed mind: who has gone unserved changed
        }
        if matches!(turn.phase, Phase::Waiting) {
            let resuming = Instant::now();
            let resumed = self.resume(turn);
            self.record.send(record::Fact::Busy { started: resuming, ended: Instant::now(), work: Work::Resume, tokens: 0, frame: self.lane.frame() });
            let from = resumed?;
            self.lane.observe(Observation::Reused { mind: turn.id, reused: from as u64, prompt: turn.rows as u64 });
            if from >= turn.rows {
                return Err(TurnError::NothingDecoded);
            }
            turn.phase = Phase::Prefilling { pos: from };
            if turn.spent.milestones.start() {
                let since_admit_ms = record::whole_ms(turn.submitted.elapsed());
                let started = transition::At::FrameStarted { since_admit_ms, reused_tokens: from, prompt_tokens: turn.rows, switched: turn.spent.switches > 0 };
                self.transition(turn, started);
            }
        }
        turn.entering(newly_bound);
        let stepping = Instant::now();
        let before = turn.phase;
        let (advanced, decoding, prefill_from, at) = match std::mem::replace(&mut turn.phase, Phase::Waiting) { // at: where the step begins
            Phase::Waiting => (Err(TurnError::NothingDecoded), false, None, 0), // moves nothing, so its position is never read
            Phase::Prefilling { pos } => (self.prefill_chunk(turn, pos).map(|()| Advanced::Continues), false, Some(pos), pos),
            Phase::Decoding { token, pos, generated } => (self.decode_token(turn, token, pos, generated), true, None, usize::from(pos)),
        };
        // a step the device failed leaves her where it began: her recovery rewinds from there (driver/recover.rs)
        if advanced.as_ref().is_err_and(TurnError::device_failed) {
            turn.phase = before;
        }
        let moved = match (decoding, prefill_from) {
            (true, _) => Moved::Decode,
            (false, Some(from)) => Moved::Prefill { from },
            (false, None) => Moved::Nothing,
        };
        self.account(turn, &advanced, Kind { moved, at, switched }, stepping);
        advanced
    }

    /// What every step does once it ran: her wait restarts, the lane hears what she moved, her time is booked by
    /// phase, and her first progress and her end are recorded.
    pub(super) fn account(&mut self, turn: &mut Turn, advanced: &Result<Advanced, TurnError>, kind: Kind, stepping: Instant) {
        let Kind { moved, at, switched } = kind;
        let (decoding, prefill_from) = match moved {
            Moved::Decode => (true, None),
            Moved::Prefill { from } => (false, Some(from)),
            Moved::Nothing => (false, None),
        };
        let stepped = Instant::now();
        turn.ready_since = stepped;
        let took = stepped.saturating_duration_since(stepping);
        // what the step moved: one token decoded, or the prefill chunk up to where she now stands
        let tokens = match (prefill_from, &turn.phase) {
            (Some(from), Phase::Prefilling { pos }) => pos.saturating_sub(from),
            (Some(from), Phase::Decoding { .. }) => turn.rows.saturating_sub(from),
            (Some(_), Phase::Waiting) | (None, _) => usize::from(decoding && advanced.is_ok()),
        };
        self.record_swaps(); // the moves before this step reach the lane first: a switched step is priced against them
        self.lane.observe(Observation::Stepped { mind: turn.id, took, tokens: tokens as u64, at: at as u64, prefill: !decoding, switched });
        self.watch_compute(&super::compute_watch::Landed { mind: turn.id, work: if decoding { Work::Decode } else { Work::Prefill }, tokens: tokens as u64, at: at as u64, switched });
        if let Ok(Advanced::Done { tokens_generated, .. }) = advanced {
            self.lane.observe(Observation::TurnEnded { mind: turn.id, decoded: *tokens_generated as u64 });
            if let Some(account) = self.engine.tier().device_account() {
                self.cost.reported(&self.model_id, account.context, account.compute);
                continuum_base::probe!(class = "persona.engine.device_account", at = "turn_end", allocated = account.allocated, context = account.context, compute = account.compute, kept_graphs = self.engine.tier().kept_graph_bytes(), bound = self.bound() as u64, at_tokens = at as u64,
                    working_set = account.working_set, beyond = account.allocated.saturating_sub(account.model + account.context + account.compute),
                    "the device at a turn's end: what it holds beyond this engine's own model, context and compute");
            }
        }
        if decoding {
            turn.spent.decode += took;
        } else {
            turn.spent.prefill += took;
        }
        prefill_rate::observe(turn, prefill_from);
        if let (Some(_), Phase::Decoding { .. }) = (prefill_from, &turn.phase) {
            self.say_read_cost(); // her prefill landed: what it measured is readable before her answer ends
        }
        self.record.send(record::Fact::Busy { started: stepping, ended: stepped, work: if decoding { Work::Decode } else { Work::Prefill }, tokens: tokens as u64, frame: self.lane.frame() });
        if turn.spent.milestones.step(advanced.is_ok()) {
            let progress = transition::At::FirstProgress { since_admit_ms: record::whole_ms(turn.submitted.elapsed()), step_ms: record::whole_ms(took), prefill: !decoding };
            self.transition(turn, progress);
        }
        if let Ok(Advanced::Done { .. }) = advanced {
            self.report_footprint(turn.id, turn.tenure());
        }
    }

    /// Rewind the active mind to her kept checkpoint (taken out and put back, so the engine can read
    /// it while it moves her). A sealed point's rows are read where they lie — its extent pins her slab for the call
    /// (card ef91d28c): her ladder holds extents, not anonymous memory, across a rewind.
    pub(super) fn rewind_to_checkpoint(&mut self, end: usize) -> Result<(), TurnError> {
        if let Some(her) = self.engine.active() {
            self.let_go(her); // lessons reading her pages (`lesson_head.rs`): her rows past `end` are about to be cut
        }
        let mut snapshot = self.engine.active_mut().ok_or(TurnError::NoneActive)?.parts_mut().tokens.take_at(end).ok_or(TurnError::NoneActive)?;
        // §548's check at the only moment laziness can pay for it: a restored point proves its rows here, before her
        // first rewind reads them. A mismatch loses that rung — this snapshot is dropped, never put back, so her
        // extent's run returns to her slab and her turn degrades through the caller's failed-rewind path; nothing
        // unverified ever serves.
        if !snapshot.prove_pending() {
            return Err(TurnError::RungUnverified);
        }
        // The body is never taken out of the snapshot: a refused rewind finds it exactly as it was, and put_back below
        // restores her ladder with it. A sealed point reads its extent's bytes into the engine's rewind-from source;
        // a warm handle rewinds from its own buffer as ever.
        let rewound = snapshot.with_body(|body| match body {
            super::history::CheckpointBody::Sealed { blocks, rows, .. } => rows.read(|bytes| self.engine.rewind_active_from(blocks, bytes)),
            super::history::CheckpointBody::Warm(blocks) => self.engine.rewind_active(blocks),
        });
        self.record(|her| her.tokens.put_back(snapshot))?;
        Ok(rewound?)
    }

    /// Checkpoint the active mind at `end` tokens held: at a boundary into her checkpoint's buffers, or as a rung on her
    /// ladder. A refused take keeps none, so a later act restarts instead of rewinding to a stale one; a refused rung
    /// ends this turn's rungs (Codex on 9d3c458026: an unmeasured take read as due at every chunk, so a failing capture
    /// would be retried in the serving path at every step). Every attempt's cost is hers, paced or not.
    pub(super) fn keep_checkpoint(&mut self, turn: &mut Turn, keep: Keep, end: usize) -> Result<(), TurnError> {
        let taking = Instant::now();
        let history = &mut self.engine.active_mut().ok_or(TurnError::NoneActive)?.parts_mut().tokens;
        // a view end this turn prefilled past is its own, withdrawn if it goes unanswered; one where it started (a follow's
        // seam) she had already answered, and stays hers
        let advances = matches!(keep, Keep::At(Boundary::View)) && end > turn.spent.reused && history.view_end().is_none_or(|current| current < end);
        let buffer = match keep {
            Keep::At(kind) => history.capture_buffer(kind, end),
            Keep::Rung => llama::PersonaCheckpoint::new(),
        };
        let kept = match buffer {
            None => {
                continuum_base::probe!(class = "persona.engine.checkpoint_allocation_failed", persona = %turn.id.0,
                    expected_end = end as u64, "native checkpoint buffer allocation failed");
                false
            }
            Some(mut blocks) => {
                // A rung's take seals into her slab (card ef91d28c): its recurrent rows lie committed in one extent of
                // it, the point is a header plus that extent, and no ~63 MiB owned buffer per rung is ever allocated —
                // what parked minds' 85 whole copies cost on the M5 goes with the take itself. A boundary's take stays
                // warm in its reusable buffer: an extent cannot cross a stop yet (a restored point needs a header-
                // carrying handle the fork does not offer; asked of Fable), and her boundaries are what every act
                // rewinds to — they cross stops as their files, exactly as ever.
                let taken = if matches!(keep, Keep::Rung) {
                    self.engine.checkpoint_active_into(&mut blocks)
                } else {
                    self.engine.checkpoint_active(&mut blocks).map(|pos| (pos, continuum_persona_llama::KeptTake::Ordinary))
                };
                match taken {
                    Ok((pos, taken)) if pos as usize + 1 == end => {
                        let took = taking.elapsed();
                        // A sequence that decoded nothing (Stateless) or a context without recurrent rows (Ordinary —
                        // every boundary take here) keeps its handle warm; only a rung's Rows seals.
                        let body = match taken {
                            continuum_persona_llama::KeptTake::Rows(rows) => super::history::CheckpointBody::Sealed { blocks, rows, pending: None }, // a fresh take was taken under this core's hands: nothing to prove
                            continuum_persona_llama::KeptTake::Stateless | continuum_persona_llama::KeptTake::Ordinary => super::history::CheckpointBody::Warm(blocks),
                        };
                        self.record(|her| match keep {
                            Keep::At(kind) => her.tokens.save(kind, body, end, &turn.basis),
                            Keep::Rung => her.tokens.save_rung(body, end, &turn.basis),
                        })?;
                        self.record(|her| her.tokens.took_checkpoint(took))?;
                        turn.spent.advanced_view |= advances;
                        true
                    }
                    Ok((pos, _taken)) => {
                        continuum_base::probe!(class = "persona.engine.checkpoint_misaligned", persona = %turn.id.0,
                            expected_end = end as u64, native_position = i64::from(pos), "discarded misaligned native checkpoint");
                        false
                    }
                    Err(error) => {
                        continuum_base::probe!(class = "persona.engine.checkpoint_failed", persona = %turn.id.0,
                            expected_end = end as u64, error = %error, "native checkpoint capture failed");
                        false
                    }
                }
            }
        };
        if !kept && matches!(keep, Keep::Rung) {
            turn.spent.rungs = super::turn::Rungs::Refused;
        }
        turn.spent.checkpoint_ms += record::whole_ms(taking.elapsed());
        Ok(())
    }

    /// Whether a resident's long prefill is due a rung on her ladder at `end`, `since` of prefill past this turn's last
    /// checkpoint (`history::rungs`). Only a recurrent state needs one: attention rows are cut back anywhere, a one-off
    /// is never resumed, and a turn whose rung was refused takes no more.
    fn rung_due(&mut self, turn: &Turn, end: usize, since: std::time::Duration) -> bool {
        self.model.has_recurrent_state()
            && turn.tenure().kept()
            && self.engine.active_mut().is_some_and(|her| her.parts().tokens.rung_due(end, since, turn.spent.rungs.refused()))
    }

    /// One chunk of her prompt from `pos`, alone on the Core. The last chunk asks for logits and samples her first
    /// token; only it is sampled, since the sampler accepts what it samples (Codex on #6140).
    pub(super) fn prefill_chunk(&mut self, turn: &mut Turn, pos: usize) -> Result<(), TurnError> {
        if pos >= turn.prompt.len() {
            return self.visual_chunk(turn, pos);
        }
        let chunk = self.plan_chunk(turn, pos, 0)?;
        self.run_chunk(turn, chunk)
    }

    /// Both text and projected rows spend the same lane grant.
    pub(super) fn prefill_grant(&self, room: usize) -> usize {
        // The whole batch less the rows riding with her: a waiter's bound never shrinks her chunk (the M5, 2026-12-16:
        // chunks sized to the waiters' slack ran 64 tokens, half of each step off the GPU, prefill at 75 tok/s)
        let most = self.batch_tokens().saturating_sub(room).max(1);
        // a background turn leading while acts wait takes the rows her class is owed (the lane's debt), never the batch
        let most = match self.lane.prefill_rows() {
            Some(rows) => most.min(rows.get() as usize), // u32 to usize: lossless on every target this runs on
            None => most,
        };
        most
    }

    /// Her next chunk from `pos`, leaving `room` of the engine's batch to other minds' rows in the same step.
    pub(super) fn plan_chunk(&mut self, turn: &Turn, pos: usize, room: usize) -> Result<Chunk, TurnError> {
        // A chunk never runs past her view's end, so she can be checkpointed exactly there.
        let limit = turn.boundaries.next_end(pos, turn.prompt.len());
        let most = self.prefill_grant(room);
        let end = pos.saturating_add(most).min(limit);
        // her own prefill with labels on, into her shadow (MIND-PARTS §8c): her newest rows at her pace. A step whose
        // only row is the one she samples from has nothing to learn.
        // Only what she newly lived learns: an appended tail. A rewind or a restart re-prefills history she already
        // lived (the M5 08:09-08:24Z, a2cab54f1a: learning on post-restart re-prefill took 399 s of 900, 1 act against
        // 21), and a one-off turn is not hers: a request in her name with no room is one (`turn_stream`).
        // An append is lived only when it follows a generation of hers (`seam`): a whole prompt that extends what she
        // holds is a re-read a stop interrupted, continued from its checkpoint (the M5 04:29-04:46Z, 1178bd3bf1: Atlas
        // held 77,033 of a 346,115-token rebuild at the stop, the rest appended and learned row by row, 365 updates
        // in 17 min at 190 tok/s of prefill while no other turn ended).
        let lived = turn.learner().is_some() && turn.spent.start.is_some_and(|start| start.lived(turn.seam.is_some()));
        let learns = match turn.learner() {
            Some(owner) if lived && !(end - pos == 1 && end == turn.prompt.len()) => self.in_work_learns(turn.id, owner, &turn.genes),
            Some(_) | None => None,
        };
        // a labelled run ends its sequence's rows in a batch (the fork's batch init): the row she samples from
        // follows in its own step (the M5 07:03Z: "position 10 follows a labelled run of sequence 0")
        let end = if learns.is_some() && end == turn.prompt.len() { end - 1 } else { end };
        // a step that learns carries only its labelled rows: their gradient flows back through every row of the step,
        // and rows already in her cache cost the backward nothing (the M5 07:33Z: one labelled row at the end of a
        // 1,024-row step took 19-23 s); the rest of the chunk serves in her next step
        let end = match &learns {
            Some(learns) => end.min(pos.saturating_add(learns.newest.get() as usize)), // u32 to usize: lossless
            None => end,
        };
        let last = end == turn.rows;
        let labelled = learns.as_ref().map(|learns| learns.newest);
        let from = Pos::try_from(pos).map_err(|_| TurnError::TooLong)?;
        Ok(Chunk { pos, end, last, labelled, from, learns })
    }

    /// Her planned chunk as her whole step, she being the active mind already: planned once, so her learning pace
    /// is asked once (`in_work_learns` advances it).
    pub(super) fn step_chunk(&mut self, turn: &mut Turn, chunk: Chunk) -> Result<Advanced, TurnError> {
        if turn.req.response_tx.is_closed() {
            return Err(TurnError::CallerReleased);
        }
        turn.spent.longest_gap = turn.spent.longest_gap.max(turn.ready_since.elapsed());
        let stepping = Instant::now();
        let at = chunk.pos;
        let before = turn.phase;
        turn.phase = Phase::Waiting; // as `step` holds it while she steps: a refused chunk leaves her nothing to resume
        let advanced = self.run_chunk(turn, chunk).map(|()| Advanced::Continues);
        if advanced.as_ref().is_err_and(TurnError::device_failed) {
            turn.phase = before; // her recovery rewinds from where the failed chunk began
        }
        self.account(turn, &advanced, Kind { moved: Moved::Prefill { from: at }, at, switched: false }, stepping);
        advanced
    }

    /// Her planned chunk, alone on the Core.
    fn run_chunk(&mut self, turn: &mut Turn, chunk: Chunk) -> Result<(), TurnError> {
        let Chunk { pos, end, last, labelled, from, learns } = chunk;
        let len = end - pos;
        let stepping = Instant::now();
        // a chunk that learns is served like any other, unlabelled: its labels are decoded beside her stream once it
        // has landed, from her point here (`in_work/branch.rs`), so no cell her shadow touched stays in her context
        let beside = learns.zip(labelled).map(|(learns, labelled)| (learns, labelled, self.point_before(turn.owner(), pos)));
        self.engine.submit(Step { tokens: Tokens::Span { of: Arc::clone(&turn.prompt), from: pos, to: end }, from, logits_at_end: last, genes: Arc::clone(&turn.genes), learns: None })?;
        self.tell_pager(continuum_persona_llama::kv_pager::KvAct::Grew); // her pages grew by the chunk: the room is read again
        if !last {
            self.engine.settle()?;
            turn.landed_rows(len);
            let labelled = match beside {
                Some((learns, labelled, begins)) => {
                    let again = Step { tokens: Tokens::Span { of: Arc::clone(&turn.prompt), from: pos, to: end }, from, logits_at_end: false, genes: Arc::clone(&turn.genes), learns: Some(learns) };
                    self.learn_beside(begins, labelled, again)?
                }
                None => None, // no row of this chunk learns
            };
            return self.chunk_landed(turn, pos, end, labelled, stepping.elapsed());
        }
        let at = i32::try_from(len - 1).map_err(|_| TurnError::TooLong)?;
        let token = self.engine.tier().sample(&mut turn.req.sampler, at);
        // reading her logits waited for the chunk; settling here credits it as her service (it returns at once).
        // Without it the chunk that ends her prompt, the largest step she takes, counted for none of her tenure.
        self.engine.settle()?;
        turn.landed_rows(len);
        let token = token?;
        if let Some(hers) = turn.req.stream.resident() {
            self.in_work_stepped(hers, u32::try_from(len).map_err(|_| TurnError::TooLong)?, labelled, stepping.elapsed());
        }
        self.record(|her| her.tokens.append(&turn.prompt[pos..end]))?;
        self.report_footprint(turn.id, turn.tenure());
        let pos = Pos::try_from(end).map_err(|_| TurnError::TooLong)?;
        turn.phase = Phase::Decoding { token, pos, generated: turn.emitted_before };
        Ok(())
    }

    /// Once a chunk short of her prompt's end landed (alone or riding a batch): her rows are hers, her checkpoint or
    /// rung is kept where due, and she stands at `end`.
    pub(super) fn chunk_landed(&mut self, turn: &mut Turn, pos: usize, end: usize, labelled: Option<NonZeroU32>, took: Duration) -> Result<(), TurnError> {
        if let Some(hers) = turn.req.stream.resident() {
            self.in_work_stepped(hers, u32::try_from(end - pos).map_err(|_| TurnError::TooLong)?, labelled, took);
        }
        self.record(|her| her.tokens.append(&turn.prompt[pos..end]))?;
        let prefilled = turn.spent.prefill + took;
        if let Some(kind) = turn.boundaries.at(end) {
            self.keep_checkpoint(turn, Keep::At(kind), end)?;
            turn.spent.kept_at = prefilled;
        } else if self.rung_due(turn, end, prefilled.saturating_sub(turn.spent.kept_at)) {
            self.keep_checkpoint(turn, Keep::Rung, end)?;
            turn.spent.kept_at = prefilled;
        }
        turn.phase = Phase::Prefilling { pos: end };
        Ok(())
    }

    /// Emit her sampled token and, unless she stopped, decode it and sample the next.
    pub(super) fn decode_token(&mut self, turn: &mut Turn, token: i32, pos: Pos, generated: usize) -> Result<Advanced, TurnError> {
        let generated = match self.before_decode(turn, token, pos, generated) {
            Before::Ends(advanced) => return Ok(advanced),
            Before::Goes(generated) => generated,
        };
        let forward = Instant::now();
        let reused_before = self.engine.tier().graphs_reused();
        let encodes_before = llama::EncodeCounts::now();
        self.engine.submit(Step { tokens: Tokens::One(token), from: pos, logits_at_end: true, genes: Arc::clone(&turn.genes), learns: None })?;
        turn.spent.forward += forward.elapsed();
        turn.spent.graphs_reused += self.engine.tier().graphs_reused().saturating_sub(reused_before);
        if let (Some(before), Some(after)) = (encodes_before, llama::EncodeCounts::now()) {
            *turn.spent.encodes.get_or_insert_with(Default::default) += after.since(before);
        }
        self.record(|her| her.tokens.push(token))?;
        // Wait for the forward pass here, where reading her logits would wait anyway, so the GPU's
        // time and the sampler's are measured apart.
        let landing = Instant::now();
        self.engine.settle()?;
        turn.spent.gpu += landing.elapsed();
        turn.landed_rows(1);
        self.after_decode(turn, pos, generated)
    }

    /// Before her token is decoded: her turn's end if it ends at this token (end of generation, a stop, her cap,
    /// her context's last position), else the token emitted and counted.
    pub(super) fn before_decode(&mut self, turn: &mut Turn, token: i32, pos: Pos, generated: usize) -> Before {
        let held = pos.get() as usize; // u32 to usize: lossless
        let done = |generated, end| Before::Ends(Advanced::Done { tokens_generated: generated, end, held });
        if self.model.is_eog_token(token) {
            return done(generated, super::super::TurnEnd::Finished);
        }
        // Emit raised her halt flag: a stop sequence ended her answer, her caller hung up, or her
        // answer became one cycle repeated. What her blocks computed stays hers.
        match turn.halt.raised() {
            Some(emit::Why::Stopped) => return done(generated, super::super::TurnEnd::Stopped),
            Some(emit::Why::Repeating) => return done(generated, super::super::TurnEnd::Repeating),
            None => {}
        }
        // The token goes to Emit (text, stop sequences, her caller) and the engine goes on.
        if let Some(member) = &mut turn.spent.service { member.emitted = 1; }
        self.emit.send(emit::Out::Token { answer: turn.answer, token });
        let generated = generated + 1;
        if generated >= turn.req.max_tokens {
            return done(generated, super::super::TurnEnd::AtCap);
        }
        // Her reply grows into the context; at its last position her turn ends, everything kept.
        if !self.capacity.holds(pos) || self.capacity.admit(turn.rows.saturating_add(generated - 1)).is_err() {
            return done(generated, super::super::TurnEnd::CapacityReached);
        }
        Before::Goes(generated)
    }

    /// Once her token's decode landed: her next token sampled from that decode's one output.
    fn after_decode(&mut self, turn: &mut Turn, pos: Pos, generated: usize) -> Result<Advanced, TurnError> {
        let sampling = Instant::now();
        let next = self.engine.tier().sample(&mut turn.req.sampler, 0)?;
        turn.spent.sample += sampling.elapsed();
        turn.phase = Phase::Decoding { token: next, pos: pos.advanced(1).map_err(|_| TurnError::TooLong)?, generated };
        Ok(Advanced::Continues)
    }
}

/// What a step was, for its accounting ([`Driver::account`]).
#[derive(Clone, Copy)]
pub(super) struct Kind {
    pub(super) moved: Moved,
    /// Where the step began.
    pub(super) at: usize,
    pub(super) switched: bool,
}

/// What kind of work a step did.
#[derive(Clone, Copy)]
pub(super) enum Moved {
    /// A token decoded.
    Decode,
    /// A prefill chunk from `from`.
    Prefill { from: usize },
    /// Nothing (a waiting turn that found nothing to decode).
    Nothing,
}

/// Her next prefill chunk, planned: `pos..end` of her prompt, the last one sampled from, and what of it learns.
pub(super) struct Chunk {
    pub(super) pos: usize,
    pub(super) end: usize,
    pub(super) last: bool,
    pub(super) labelled: Option<NonZeroU32>,
    pub(super) from: Pos,
    pub(super) learns: Option<continuum_persona_llama::Learns>,
}

/// Before a token's decode: her turn ends here, or it goes on with this many generated.
pub(super) enum Before {
    Ends(Advanced),
    Goes(usize),
}
