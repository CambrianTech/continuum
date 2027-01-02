//! What reaches the frame loop: submissions taken and admitted, and a stop's suspend and preservation of every mind.

use super::*;

impl Driver<'_, '_> {
    /// Hand each stage what waited while it was full, before anything newer.
    pub(super) fn flush(&mut self) {
        self.emit.flush();
        self.record.flush();
        if let Some(pager) = self.pager.as_mut() {
            pager.flush();
        }
    }

    /// Each outbox wakes on its own consumer's space. Both retain undelivered items
    /// when an incoming submission interrupts the drain.
    pub(super) async fn drain(&mut self) {
        tokio::join!(self.emit.drain(), self.record.drain());
    }

    /// Whether anything still waits for a stage that was full.
    pub(super) fn holding(&self) -> bool {
        self.emit.waiting() + self.record.waiting() > 0
    }

    /// Route what arrived: a turn into the frame loop (refused once the stop has suspended every
    /// mind), or the stop's suspend.
    /// A stop is handed back, not acknowledged here: the loop writes its last records first.
    #[must_use = "a stop must be acknowledged once its records are written"]
    pub(super) fn take(&mut self, submission: Submission, turns: &mut Vec<Turn>) -> Option<Stop> {
        match submission {
            Submission::Turn(req) if self.stopping => {
                tell(&req.turn.response_tx, TokenEvent::Error("the engine is stopping: her minds are preserved, and her turn starts after it restarts".into()));
                None
            }
            Submission::Turn(req) => {
                self.admit(req, turns);
                None
            }
            Submission::Learning(job) if self.stopping => {
                job.refuse("the engine is stopping");
                None
            }
            Submission::Learning(job) => {
                self.learning.queue(job);
                None
            }
            Submission::RoomChanged => None, // the next pick reads the room
            Submission::Eye(_) if self.stopping => None, // the next start reads its projector from the disk
            Submission::Eye(eye) => {
                let layout = self.engine.tier().row_layout(&eye);
                self.sight.seat(*eye, layout);
                None
            }
            Submission::NeedsChanged => {
                for (answer, need) in self.hosted.fold(Instant::now(), &self.lane) {
                    if let Some(turn) = turns.iter_mut().find(|turn| turn.answer == answer) {
                        turn.req.urgency = need;
                    }
                }
                None
            }
            Submission::Suspend(reply) => {
                self.end_learning("the engine is stopping");
                Some(Stop { reply, suspension: self.suspend(turns) })
            }
        }
    }

    /// The root suspend (CONTINUUM-ENGINE 4.16): no new turn is taken, turns in flight end (what her
    /// blocks computed stays hers), and every mind is preserved: bound, rewound to her view's
    /// checkpoint (so a restart resumes exactly at her view), retired through the pipeline, then her
    /// blocks and token history written. The manifest naming every preserved mind is published last:
    /// it is the commit point. A mind not preserved is reported, never silently dropped.
    pub(super) fn suspend(&mut self, turns: &mut Vec<Turn>) -> Suspension {
        self.stopping = true;
        for turn in std::mem::take(turns) {
            self.end(turn, Ending::Stopping);
        }
        let minds: Vec<_> = self.parked.values().chain(self.engine.units())
            .filter(|mind| resident(mind)).map(|mind| mind.id()).collect(); // cold: once, at a stop
        let blocked = |cause: Uuid, why: String| {
            let retained = if minds.is_empty() {
                vec![(cause, why)]
            } else {
                minds.iter().map(|mind| (mind.0, why.clone())).collect() // cold: once, at a stop
            };
            Suspension { preserved: 0, retained }
        };
        if let Some(id) = self.engine.retiring() {
            if let Err(why) = self.retire_previous() {
                return blocked(id.0, format!("copy-out of {:?} blocked preservation: {why}", id.0));
            }
        }
        self.lane.save();
        let Some(mut store) = self.store.take() else {
            return blocked(Uuid::nil(), "this node has no home to preserve minds in".into());
        };
        // This stop's generation: every mind's blocks go to a file no published manifest names, and the
        // manifest naming them is published only once every write has landed (preserve.rs).
        // It is held in flight from here to the end of this stop, so relief never takes a file of it for an old one.
        let writing = match preserve::Generation::reserve(store.dir()) {
            Ok(writing) => writing,
            Err(why) => {
                self.store = Some(store);
                return blocked(Uuid::nil(), format!("this stop's generation could not be reserved in the store: {why}"));
            }
        };
        let generation = writing.generation();
        let mut entries = Vec::new();
        let mut retained = Vec::new();
        let handing = std::time::Instant::now();
        for id in minds {
            match self.preserve(id, &mut store, generation) {
                Ok(entry) => entries.push(entry),
                Err(why) => retained.push((id.0, why.to_string())), // the stop's report: Display at the edge // cold: once, at a stop
            }
        }
        let minds_took = handing.elapsed();
        let keeping = std::time::Instant::now();
        self.keep_in_work(&mut store);
        let in_work_took = keeping.elapsed();
        let preserved = entries.len();
        let manifest = preserve::next_manifest(store.last(), store.held(), &entries);
        let served = preserve::ServedModel { model: self.model_id.clone() }; // cold: once, at a stop
        let published = store.publish(&served, &manifest);
        let publish = published.cost;
        match published.outcome {
            Ok(unremoved) => retained.extend(unremoved.into_iter().map(|(path, why)| (Uuid::nil(), format!("an unnamed block file {} was not removed: {why}", path.display())))),
            Err(why) => retained.push((Uuid::nil(), format!("this stop's manifest was not saved, so the last complete generation stands: {why}"))),
        }
        continuum_base::probe!(class = "persona.engine.suspended", preserved = preserved as u64, retained = retained.len() as u64,
            minds_ms = minds_took.as_millis() as u64, in_work_ms = in_work_took.as_millis() as u64, publish = ?publish.ended(), save_ms = publish.save().as_millis() as u64,
            list_ms = publish.list().map(|took| took.as_millis() as u64), sweep_ms = publish.swept().map(|(took, _)| took.as_millis() as u64), removed = publish.swept().map(|(_, removed)| removed), "the engine's stop preserved its minds");
        // logged too: a stop's probes can be lost as the process ends (none reached the probe file on
        // the M5's first suspend, 2026-11-19 03:57Z)
        runtime::logger("persona-scheduler").info(&format!("the stop preserved {preserved} minds; not preserved: {retained:?}"));
        self.store = Some(store);
        self.record_swaps(); // a stop moves every mind out: those moves are swaps too
        Suspension { preserved, retained }
    }

    /// A faulted device ends this engine, never its minds: each is handed over exactly as a stop hands her over, so
    /// the engine serving recreates resumes her where she was. A parked mind waits in her own storage and goes with
    /// no device work; a mind the failed device still held is reported if she cannot be moved, never dropped
    /// unsaid. 2026-12-12 16:41Z, the M5: a Metal out-of-memory faulted the engine and its close deleted every
    /// mind's KV file, so the next start refused all eight resumes and re-prefilled 16k to 493k tokens each.
    pub(super) fn preserve_after_fault(&mut self, turns: &mut Vec<Turn>) {
        let Suspension { preserved, retained } = self.suspend(turns);
        continuum_base::probe!(class = "persona.engine.fault_preserved", preserved = preserved as u64, retained = ?retained,
            "the faulted engine handed its minds over for the engine that replaces it");
    }

    /// One mind handed over in `generation`: bound, rewound to her view, retired through the
    /// pipeline, her files written and moved (preserve/mind_files.rs). Her entry names them; it is
    /// published with the stop's manifest.
    pub(super) fn preserve(&mut self, id: PersonaId, store: &mut preserve::Preserved, generation: preserve::Generation) -> Result<preserve::PreservedMind, PreserveError> {
        // Saved exactly as a swap leaves her: everything she holds, never rewound to a checkpoint first. Her blocks are
        // exact through her last token (mid-prefill too), and her next turn's reuse rewinds to the checkpoint handed
        // over only when her prompt no longer holds them. The rewind cost Atlas a 31-minute prefill at the M5's 03:54Z
        // stop and his whole 175k context at 03:16Z: he resumed at his 11,246-token head both times.
        // A parked mind is already as a swap leaves her, so she is handed over from where she waits. Binding her first
        // cost two whole copies at every stop, and a pool with no room for her refused the bind, so she was not saved,
        // and the manifest kept an entry whose KV file her last restore had moved away (the M5's 18:57Z stop,
        // 2026-12-11: 75ece751 and 647b292b resumed cold and re-prefilled 166k tokens in 453 s).
        self.let_go(id); // a lesson reading her pages lets go before she is handed over: the child before its parent
        if !self.parked.contains_key(&id) {
            self.switch_to(id, Tenure::Resident)?;
            if self.engine.retire_active()?.is_some() {
                self.retire_previous()?;
            }
        }
        let her = self.parked.remove(&id).ok_or(PreserveError::NotReturned)?;
        let (epoch, mut parts) = (her.epoch().0, her.into_parts());
        // Her ladder's sealed points cross as extents (card ef91d28c): leaving_checkpoints moves each body out of her
        // history whole — an extent is not copyable — and the stop surrenders them to her slab's handover. Nothing is
        // read back into memory for a handover any more.
        let leaving = preserve::Leaving { proved: parts.tokens.proved(), checkpoints: parts.tokens.leaving_checkpoints(&parts.genome), persona: id.0, epoch, basis: parts.genome.genes, genes: &parts.genome.sources, blocks: parts.blocks, held: parts.tokens.tokens(), answered: parts.tokens.mark() };
        Ok(store.hand_over(leaving, generation)?)
    }

    /// Her prompt for an act following `generation`, and the seam between them: her blocks' tokens through that
    /// generation, then `tail`. Refused when her blocks no longer end with it, or when the seam would hold her turn's end
    /// twice or never (the tail opens with it; her decoded generation never holds it).
    fn strand(&self, id: PersonaId, generation: continuum_types::ai::types::RequestId, tail: Vec<i32>) -> Result<(Vec<i32>, usize), super::super::ContinuationLost> {
        let history = self.engine.units().chain(self.parked.values()).find(|her| her.id() == id).map(|her| &her.parts().tokens);
        let history = history.ok_or(super::super::ContinuationLost::NotResident)?;
        let seam = history.follows(generation)?;
        // her blocks through her answered generation; anything past it (an unanswered turn's prompt) is rewritten
        let held = history.tokens().get(..seam).ok_or(super::super::ContinuationLost::StreamMoved { shared: history.tokens().len(), seam })?;
        let opens = tail.first().is_some_and(|&first| self.model.is_eog_token(first));
        let closed = held.last().is_some_and(|&last| self.model.is_eog_token(last));
        if !opens || closed {
            return Err(super::super::ContinuationLost::SeamUnmarked);
        }
        let mut prompt = Vec::with_capacity(seam + tail.len());
        prompt.extend_from_slice(held);
        prompt.extend(tail);
        Ok((prompt, seam))
    }

    /// Take a submission into the frame loop: its token ids and its sampler, both built on her own
    /// thread. A turn the stream cannot hold is refused at once, before it waits for a frame.
    pub(super) fn admit(&mut self, GenerationRequest { prompt, turn: mut req }: GenerationRequest<llama::ProjectedVisual>, turns: &mut Vec<Turn>) {
        // The mind this turn continues is her stream: her persona's own, or her mind room's for
        // private thinking, each kept whole and switched by pointer. The stream says whose it is and
        // whether it is private; a request that names no stream of hers is a one-off.
        // One writer per external session: a call that arrives while another of its session is still running runs
        // beside it as a one-off, and is one from here on (its tenure, its record, its end), so the session's context
        // has one turn writing it until that turn's own end releases it, whatever its caller did meanwhile.
        if let super::super::TurnStream::External(session) = req.stream {
            if turns.iter().any(|turn| turn.id.0 == session.id()) {
                req.stream = super::super::TurnStream::OneOff;
            }
        }
        let id = match req.stream {
            super::super::TurnStream::Resident(stream) => PersonaId(stream.id()),
            super::super::TurnStream::External(session) => PersonaId(session.id()),
            super::super::TurnStream::OneOff => PersonaId(Uuid::new_v4()),
        };
        let tenure = Tenure::from(req.stream);
        // the record's flag: not a resident's act (a one-off, or an external session's call)
        let one_off = !tenure.resident();
        // A turn this Core's stream cannot hold, prompt and asked-for reply, is refused at the door
        // with the numbers, before any prefill is spent on it; her caller refits to the stream.
        // her prompt, and where her view ends in it: a follow's view ends where it appends, its seam, which she must still
        // hold when she is bound (resume.rs); her checkpoint there is what her next act resumes from
        let mut visual = None;
        let (prompt, seams, seam) = match prompt {
            Prompt::Visual { head, seams, input } => {
                let view = reuse::interior_end(head.len());
                visual = Some(input);
                (head, super::super::Seams { view, ..seams }, None)
            }
            // an external session resends its conversation, so this prompt is what its next call shares: its view ends
            // one token short of the prompt's end, the last place a checkpoint is kept before the chunk that samples
            // (`chunk_landed`), and that checkpoint is what the next call resumes from (a recurrent state cannot be cut
            // back to a place nothing was kept at)
            Prompt::Whole { tokens, seams } if tenure == Tenure::External => {
                let view = reuse::interior_end(tokens.len());
                (tokens, super::super::Seams { view, ..seams }, None)
            }
            Prompt::Whole { tokens, seams } => (tokens, seams, None),
            Prompt::After { generation, tail } => match self.strand(id, generation, tail) {
                Ok((followed, seam)) => (followed.into(), super::super::Seams { settled: None, view: Some(seam) }, Some(seam)),
                Err(lost) => {
                    continuum_base::probe!(class = "persona.engine.follow_refused", persona = %id.0, request = %req.request, why = %lost, "an act following a generation of hers was refused at the door: her caller sends her whole prompt");
                    tell(&req.response_tx, TokenEvent::ContinuationLost(lost));
                    return;
                }
            },
        };
        // the seams cognition handed her prompt, a receipt of where a collapse rewinds her to (`Seams::settled`)
        continuum_base::probe!(class = "persona.engine.seams", persona = %id.0, request = %req.request, prompt_tokens = prompt.len() as u64,
            owner = ?req.stream.resident().map(|stream| stream.owner()), worn_genes = req.active_loras.len() as u64,
            settled = ?seams.settled, view = ?seams.view, "where her prompt is expected to stay unchanged");
        let rows = match &visual {
            Some(input) => prompt.len() + input.rows(),
            None => prompt.len(),
        };
        if let Err(infeasible) = self.capacity.admit(rows) {
            let at = transition::At::Infeasible { prompt_tokens: infeasible.prompt_tokens, capacity: infeasible.capacity };
            self.record.send(record::Fact::Transition(transition::Transition { request: req.request, persona: id.0, one_off, at }));
            tell(&req.response_tx, TokenEvent::Exceeded(super::super::Exceeded { prompt_tokens: infeasible.prompt_tokens, capacity: infeasible.capacity }));
            return;
        }
        let (basis, genes) = Basis::of(&req.active_loras);
        self.answers += 1;
        let answer = emit::AnswerSeq(self.answers);
        let halt = Arc::new(emit::Halt::default());
        self.emit.send(emit::Out::Open { answer, persona: id.0, sink: req.response_tx.clone(), stops: std::mem::take(&mut req.stop_sequences).into(), halt: Arc::clone(&halt) });
        // her wait starts when she asked, never when this thread got to her: a turn queued behind a learning job
        // (the M5 2026-12-07 07:21Z: 79.6 s) said wait_ms 0 when it was timed from the drain
        let submitted = req.submitted;
        if tenure == Tenure::OneOff { self.live_one_offs.insert(id); }
        let owner = req.stream.resident().map(|stream| PersonaId(stream.owner()));
        let hers = owner.and_then(|owner| {
            let eligible = self.hosted.admitted(owner, residents::Hers { answer, stream: id, submitted }, Instant::now(), &self.lane);
            // she is on a stream now, whether or not her hosting was said: a seat told before any turn of hers is
            // measured (`measure_placed`)
            self.learning.placed(owner);
            eligible
        });
        // a mind whose hosting was said: her turn, on whichever stream of hers, is aged from her eligibility, composing
        // included, at her folded need
        let ready_since = match hers {
            Some(eligible) => {
                req.urgency = eligible.need;
                eligible.since
            }
            None => submitted,
        };
        let admitted = transition::Transition {
            request: req.request,
            persona: id.0,
            one_off,
            at: transition::At::Admitted { queue_depth: turns.len() + 1, urgency: req.urgency, prompt_tokens: prompt.len(), since_submit_ms: record::whole_ms(req.submitted.elapsed()) },
        };
        turns.push(Turn { rows, visual: visual.map(|input| Box::new(super::turn::Visual::Ready(*input))), req, id, prompt: prompt.into(), seam, basis, genes, phase: Phase::Waiting, submitted, ready_since, spent: Spent::default(), boundaries: Boundaries { view: seams.view, settled: seams.settled, learned: None }, answer, halt, emitted_before: 0 });
        self.record.send(record::Fact::Transition(admitted));
    }
}
