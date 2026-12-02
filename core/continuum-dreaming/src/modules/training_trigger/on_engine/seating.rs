use super::*;
use super::answers::next_lesson;
use super::memory::RowsSeen;

impl TrainingTriggerState {
    /// The authority said its board changed: a release may have granted the asks of buckets held for
    /// memory (what is free is the authority's to grant, not the trainer's to read).
    pub(crate) async fn heard_free(self: &Arc<Self>, _changed: &Free) {
        if !self.on_engine.waits_for_memory() {
            return; // nothing held: the engine is not asked what it serves
        }
        let (Some(port), Some(served)) = (port(), served_model().await) else { return };
        self.on_free(&port, &served).await;
    }

    /// Seat every bucket whose base `served_model` serves and that has a lesson waiting, through
    /// `port`. A bucket already seated learns on from what the engine says.
    pub(crate) async fn learn_on_engine(self: &Arc<Self>, port: &Arc<dyn LearnPort>, served_model: &str) -> Result<(), OnEngineError> {
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        let waiting = super::super::in_place::waiting_by_base(&store, served_model).await.map_err(OnEngineError::Journal)?;
        self.on_engine.say_unserved(served_model, &waiting.elsewhere);
        for key in waiting.here {
            if let Err(why) = self.seat_bucket(port, &key).await {
                continuum_base::probe!(class = "training.on_engine.seat_failed", persona = %key.persona_id, reason = %why,
                    "a bucket was not seated on the engine; its examples stay pending and the next pass tries again");
            }
        }
        // every bucket's newest generation is candidate work of its own, retried until taken
        self.sweep_all(served_model).await.map_err(OnEngineError::Journal)
    }

    /// Seat bucket `key` if it is not seated and has a lesson waiting, under its gate. Its rows are
    /// read again under the gate: a re-key that moved them after the pass listed the bucket leaves
    /// nothing here to seat (Codex on #6226), and the moved rows learn under their new key.
    pub(crate) async fn seat_bucket(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) -> Result<(), OnEngineError> {
        let _gate = self.submit_gates.acquire(key).await;
        if self.on_engine.seated(key) || self.on_engine.holds(key, port) {
            return Ok(());
        }
        let rows = self.rows_of(key).await;
        let seated = match rows {
            Ok(rows) => self.seat_on_engine(port, key, &rows).await,
            Err(why) => Err(why),
        };
        // A grant taken into this bucket's reserve is spent by its seat, or goes back: a bucket that
        // ends with nothing to learn (no rows, decide() not Learn, everything pending already in her
        // newest generation) or that failed to measure would otherwise pin it with no seat to spend it
        // (card 764701f0).
        if !self.on_engine.seated(key) {
            self.on_engine.release_reserve(key);
        }
        seated
    }

    /// Decide and measure `key`'s seat, sized for her next lesson.
    async fn seat_on_engine(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey, rows: &[Arrival]) -> Result<(), OnEngineError> {
        let Some(first) = rows.first() else { return Ok(()) };
        let signature = self.signature_of(key, rows).await;
        let in_flight: Vec<(Uuid, crate::genome::signature::GeneSignature)> = {
            let seats = self.on_engine.seats.lock();
            super::super::in_place::in_flight(key, seats.iter().map(|(id, held)| (&held.key, id.0, held.signature.as_ref())))
        };
        let pending = Pending { row: first, examples: rows.iter().map(|row| row.examples.len()).sum(), signature };
        let Decision::Learn(Decided { policy, signature, generation }) = decide(self, key, pending, &in_flight).await.map_err(OnEngineError::Journal)? else {
            return Ok(());
        };
        let checkpointed: HashMap<Uuid, u32> = generation.iter().flat_map(|g| g.positions.iter()).map(|p| (p.submission, p.learned)).collect();
        let Some((_, sized_for)) = next_lesson(rows, &checkpointed, &HashMap::new()) else {
            return Ok(()); // everything pending is already in her newest generation
        };
        let lesson_messages = sized_for.messages.len();
        let begin = BeginSeat { key, generation: generation.as_ref(), policy, sizing: Sizing::Trait { sized_for }, signature, persona_name: first.persona_name.clone(), checkpointed };
        let seat = self.begin_seat(port, begin)?;
        continuum_base::probe!(class = "training.on_engine.measure_told", persona = %key.persona_id, trait_kind = %key.trait_kind, seat = %seat.0, lesson_messages,
            "a trait seat was measured on the node engine; its Measured (or Refused) is what follows");
        Ok(())
    }

    /// Tell the engine to measure a seat for `begin.key` and hold it: its shadow is the bucket's newest
    /// generation when it has one, else a fresh one of the policy's geometry. The one place a seat starts,
    /// for a trait's credit and for her continuous self gene alike.
    pub(super) fn begin_seat(&self, port: &Arc<dyn LearnPort>, begin: BeginSeat<'_>) -> Result<SeatId, OnEngineError> {
        let BeginSeat { key, generation, policy, sizing, signature, persona_name, checkpointed } = begin;
        let id = Uuid::new_v4();
        let shadow = match generation {
            Some(generation) => ShadowSource::Generation(PathBuf::from(&generation.path)),
            None => ShadowSource::Fresh(FreshShadow {
                name: format!("{}-{}.gguf", bucket_stem(key), id.simple()),
                rank: policy.rank,
                alpha: policy.alpha,
                targets: policy.targets,
                top_layers: policy.top_layers,
                seed: id.as_u128() as u32, // a seed per shadow; the truncation keeps 32 of its random bits
            }),
        };
        let kind = match sizing {
            Sizing::Continuous => SeatKind::Continuous,
            Sizing::Trait { .. } => SeatKind::Trait,
        };
        let measure = Measure { seat: SeatId(id), mind: PersonaId(key.persona_id), shadow, optimizer: Optimizer::adamw(policy.learning_rate), sizing };
        let run = SeatRun::measure(port.as_ref(), measure)?;
        let seat = EngineSeat {
            key: key.clone(),
            kind,
            run,
            signature,
            persona_name,
            binding: Arc::from(format!("{}:{}:{}", key.persona_id, key.trait_kind, key.base_model)),
            checkpointed,
            names: VecDeque::new(),
            finishing: false,
            weights: Vec::new(),
        };
        self.on_engine.seats.lock().insert(SeatId(id), seat);
        Ok(SeatId(id))
    }

    /// The authority's board changed: seat each bucket held for memory whose ask it granted, on `port`
    /// while it serves `served_model`. Only held buckets are read; with none held this is nothing.
    pub(crate) async fn on_free(self: &Arc<Self>, port: &Arc<dyn LearnPort>, served_model: &str) {
        for key in self.on_engine.freed() {
            if key.base_model == served_model {
                self.seat_again(port, &key).await;
            }
        }
    }

    /// Seat `key` again now that what it waited for is free; a failure is probed and the next wake
    /// tries again.
    pub(super) async fn seat_again(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) {
        if let Err(why) = self.seat_bucket(port, key).await {
            continuum_base::probe!(class = "training.on_engine.seat_failed", persona = %key.persona_id, reason = %why,
                "a bucket whose memory was freed was not seated; its examples stay pending and the next wake tries again");
        }
    }

    /// `key`'s competence signature over `rows`: the one minted for these same rows if there is one,
    /// otherwise minted now (every example embedded) and kept for the next pass.
    async fn signature_of(&self, key: &BucketKey, rows: &[Arrival]) -> Option<crate::genome::signature::GeneSignature> {
        let seen = RowsSeen::of(rows);
        if let Some((minted_from, signature)) = self.on_engine.signatures.lock().get(key) {
            if *minted_from == seen {
                return Some(signature.clone());
            }
        }
        let minted = super::super::competence::mint_signature(key.persona_id, format!("inline:{}", key.trait_kind), &key.trait_kind, rows.iter().flat_map(|row| row.examples.iter())).await?;
        self.on_engine.signatures.lock().insert(key.clone(), (seen, minted.clone()));
        Some(minted)
    }

    /// `key`'s pending rows.
    pub(super) async fn rows_of(&self, key: &BucketKey) -> Result<Vec<Arrival>, OnEngineError> {
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        store.arrivals_in(key).await.map_err(OnEngineError::Journal)
    }
}
