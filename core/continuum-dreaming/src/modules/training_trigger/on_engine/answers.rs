use super::*;
use super::memory::{fit_beside, free_now, Lease};
use super::said::{progress_of, said_kind, seat_of, why_of};

impl TrainingTriggerState {
    /// A Said heard on the node bus, for the trainer's seats on the node engine.
    pub(crate) async fn heard_from_engine(self: &Arc<Self>, said: Said) {
        match port() {
            Some(port) => self.on_said(&port, said).await,
            None => continuum_base::probe!(class = "training.on_engine.no_port", said = ?said, "a Said arrived with no node engine installed: nothing is told for it"),
        }
    }

    /// What the engine said about one of the trainer's seats: its next act, under the bucket's gate.
    pub(crate) async fn on_said(self: &Arc<Self>, port: &Arc<dyn LearnPort>, said: Said) {
        let seat = seat_of(&said);
        let Some(key) = self.on_engine.key_of(seat) else {
            return; // a seat of another trainer, or one already let go
        };
        let gate = self.submit_gates.acquire(&key).await;
        let heard = {
            let mut seats = self.on_engine.seats.lock();
            let Some(held) = seats.get_mut(&seat) else { return };
            held.run.hear(port.as_ref(), &said)
        };
        let (steps, loss) = progress_of(&said);
        continuum_base::probe!(class = "training.on_engine.said", persona = %key.persona_id, seat = %seat.0, said = ?said_kind(&said), why = why_of(&said), steps = ?steps, loss = ?loss, acted = heard.is_some(),
            "the node engine answered one of the trainer's seats");
        let Some(heard) = heard else { return };
        let saved = matches!(heard, Heard::Saved { .. });
        let ended = matches!(heard, Heard::Released | Heard::NotSeated { .. });
        let acted = self.act(port, seat, &key, heard).await;
        drop(gate); // the candidate sweep and a seat again take this bucket's gate themselves
        match acted {
            Err(why) => {
                continuum_base::probe!(class = "training.on_engine.act_failed", persona = %key.persona_id, reason = %why,
                    "the trainer could not take its next act on a seat; the seat is let go and the journal keeps what is not committed");
                self.let_go(port, seat);
            }
            // a generation committed now is offered as a candidate now, not a pass later
            Ok(()) if saved => {
                if let Err(why) = self.sweep_bucket(&key, &key.base_model).await {
                    continuum_base::probe!(class = "training.in_place.candidate_sweep_failed", persona = %key.persona_id, reason = %why,
                        "a committed generation's candidate could not be swept now; the next pass takes it");
                }
            }
            // let go while its hold was being armed: what was freed meanwhile woke nothing for it
            Ok(()) if ended && self.on_engine.covered(&key) => self.seat_again(port, &key).await,
            Ok(()) => {}
        }
    }

    async fn act(self: &Arc<Self>, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey, heard: Heard) -> Result<(), OnEngineError> {
        let consumer = format!("learning:{}:{}", key.persona_id, key.trait_kind);
        match heard {
            Heard::LeaseWeights(rows) => {
                let weights = self.lease(port, key, Lease { consumer: &consumer, rows: &rows, whole: &rows })?;
                // the engine sizes the lesson a seat learns within what the device governs beside them
                let fit = fit_beside(&free_now(&self.authority), &rows);
                self.with_seat(seat, |held| {
                    held.weights = rows; // seating it again leases them again
                    held.run.load(port.as_ref(), weights, fit)
                });
                Ok(())
            }
            Heard::LeaseSeat { optimizer, workspace, .. } => {
                // The whole seat: what seating it again takes, its weights included.
                let whole = self.whole_seat(seat, &optimizer, &workspace);
                let optimizer = self.lease(port, key, Lease { consumer: &consumer, rows: &optimizer, whole: &whole })?;
                let workspace = self.lease(port, key, Lease { consumer: &format!("{consumer}:workspace"), rows: &workspace, whole: &whole })?;
                let view = optimizer.view().map_err(OnEngineError::Coverage)?;
                self.with_seat(seat, |held| held.run.seat(port.as_ref(), Box::new(view), optimizer, workspace));
                self.on_engine.release_reserve(key); // every stage is leased: what is left of the reserve goes back
                Ok(())
            }
            Heard::Seated { .. } | Heard::Learned { .. } | Heard::Again { .. } => self.advance(port, seat, key).await,
            Heard::TooLong { .. } | Heard::StepRefused { .. } => {
                self.with_seat(seat, |held| {
                    held.finishing = true;
                    Ok(())
                });
                self.advance(port, seat, key).await
            }
            Heard::Saved { into, steps, positions } => {
                self.commit(seat, key, Saved { into, steps, positions }).await?;
                self.advance(port, seat, key).await
            }
            Heard::Unsaved { why, .. } => {
                // nothing advances: the next seat learns again from the newest committed generation
                continuum_base::probe!(class = "training.on_engine.unsaved", persona = %key.persona_id, reason = %why,
                    "a checkpoint was refused; the seat is let go and its lessons are learned again from the last committed generation");
                self.let_go(port, seat);
                Ok(())
            }
            Heard::Uncertain => {
                continuum_base::probe!(class = "training.on_engine.uncertain", persona = %key.persona_id,
                    "a lesson's effects are uncertain: nothing it learned is kept, and the seat is let go");
                Ok(())
            }
            Heard::Quarantined { why } | Heard::Kept { why } => {
                continuum_base::probe!(class = "training.on_engine.held", persona = %key.persona_id, reason = %why,
                    "the engine holds the seat; every lease stays held until it says Released");
                Ok(())
            }
            Heard::NotSeated { .. } | Heard::Released => {
                self.on_engine.seats.lock().remove(&seat); // its guards drop here: nothing of it remains on the engine
                self.on_engine.release_reserve(key); // and what is left of its reserve
                Ok(())
            }
        }
    }

    /// Tell the seat's next act: its next lesson, or (none waiting, or finishing) a checkpoint of
    /// what it learned, or its release.
    async fn advance(self: &Arc<Self>, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey) -> Result<(), OnEngineError> {
        let rows = self.rows_of(key).await?;
        let mut seats = self.on_engine.seats.lock();
        let Some(held) = seats.get_mut(&seat) else { return Ok(()) };
        if !held.run.ready() {
            return Ok(());
        }
        // her self gene learns from her prefill as she serves and is told no lesson: it stays seated while she is
        // resident (let go with her), and what it learned is saved at each checkpoint pass and at stop
        if held.kind == SeatKind::Continuous {
            return Ok(());
        }
        if !held.finishing {
            if let Some((position, lesson)) = next_lesson(&rows, &held.checkpointed, held.run.progress()) {
                let workspace = held.run.workspace().ok_or(OnEngineError::Unanswered("a ready seat holds no workspace lease"))?;
                let admission = workspace.view().map_err(OnEngineError::Coverage)?;
                held.run.learn(port.as_ref(), position, lesson, Box::new(admission))?;
                return Ok(());
            }
        }
        if held.run.progress().is_empty() {
            return Ok(held.run.release(port.as_ref())?);
        }
        checkpoint(port.as_ref(), held)
    }

    /// Run `act` on `seat` if the trainer still holds it; a command no engine took is probed.
    fn with_seat(&self, seat: SeatId, act: impl FnOnce(&mut EngineSeat) -> Result<(), NotTold>) {
        let mut seats = self.on_engine.seats.lock();
        let Some(held) = seats.get_mut(&seat) else { return };
        if let Err(not) = act(held) {
            continuum_base::probe!(class = "training.on_engine.not_told", persona = %held.key.persona_id, not = %not,
                "a seat command was not told; the seat keeps what it holds and the next pass or Said tries again");
        }
    }

    /// Release `seat`: its leases go only on the Released that answers.
    pub(super) fn let_go(&self, port: &Arc<dyn LearnPort>, seat: SeatId) {
        self.with_seat(seat, |held| held.run.release(port.as_ref()));
    }
}

/// PURE: the next lesson of `rows`, past what the journal, the newest generation (`checkpointed`)
/// and the seat's volatile `progress` hold.
pub(super) fn next_lesson(rows: &[Arrival], checkpointed: &HashMap<Uuid, u32>, progress: &HashMap<Uuid, u32>) -> Option<(Position, Lesson)> {
    rows.iter().find_map(|row| {
        let learned = start(row.learned, checkpointed.get(&row.id).copied(), progress.get(&row.id).copied());
        let example = row.examples.get(usize::try_from(learned).ok()?)?;
        Some((Position { submission: row.id, learned }, learn_messages(example)))
    })
}

/// Tell `held` to save what it learned as a new generation in the engine train dir.
pub(super) fn checkpoint(port: &dyn LearnPort, held: &mut EngineSeat) -> Result<(), OnEngineError> {
    let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
    let name = format!("{}-{}.gguf", bucket_stem(&held.key), Uuid::new_v4().simple());
    let into = train.dir().join(format!("{name}.checkpoint"));
    held.run.checkpoint(port, into, Arc::clone(&held.binding))?;
    held.names.push_back(name);
    Ok(())
}
