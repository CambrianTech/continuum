#![cfg(test)]
use super::*;
use crate::commands::training_trigger::test_support::ex;

fn row(id: Uuid, learned: u32, examples: u64) -> Counted {
    let key = BucketKey { persona_id: Uuid::nil(), trait_kind: "geography".into(), base_model: "qwen".into() };
    Counted { id, sequence: 1, key, learned, examples }
}

// what this catches: a seat told a lesson its bucket already holds (in the journal, in the newest
// committed generation, or learned this seat and still volatile), so a lesson is learned twice, or
// a later submission's lesson told while an earlier one still waits.
#[test]
fn the_next_lesson_is_past_the_journal_the_generation_and_the_seat() {
    let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
    let rows = vec![row(a, 1, 3), row(b, 0, 2)];
    let none = HashMap::new();
    let position = next_lesson(&rows, &none, &none).expect("test: a waits");
    assert_eq!(position, Position { submission: a, learned: 1 }, "past the journal's cursor");

    let checkpointed = HashMap::from([(a, 2)]);
    assert_eq!(next_lesson(&rows, &checkpointed, &none), Some(Position { submission: a, learned: 2 }), "past the generation");

    let progress = HashMap::from([(a, 3)]);
    assert_eq!(next_lesson(&rows, &checkpointed, &progress), Some(Position { submission: b, learned: 0 }), "a is done this seat: b is next");

    let progress = HashMap::from([(a, 3), (b, 2)]);
    assert!(next_lesson(&rows, &checkpointed, &progress).is_none(), "nothing left");
}

mod whole_loop {
    mod queued_tail;
    use super::*;
    use crate::inference::learning::{GenerationOutcome, Learning, MemoryRole, MemoryRow, OptimizerStart, Price, SeatState, SeatWork, StepOutcome, TileLine, Unavailable};
    use std::num::{NonZeroU32, NonZeroU64};

    /// An engine that keeps every command it is told, in order, and takes it.
    #[derive(Default)]
    struct Kept(parking_lot::Mutex<Vec<Learning>>);

    impl LearnPort for Kept {
        fn tell(&self, learning: Learning) -> Result<(), Unavailable> {
            self.0.lock().push(learning);
            Ok(())
        }
    }

    impl Kept {
        /// The kinds told so far, by name.
        fn kinds(&self) -> Vec<&'static str> {
            self.0.lock().iter().map(|told| match told {
                Learning::Measure(_) => "measure",
                Learning::Load { .. } => "load",
                Learning::Seat(_) => "seat",
                Learning::Learn(_) => "learn",
                Learning::Checkpoint { .. } => "checkpoint",
                Learning::Release { .. } => "release",
                Learning::Demote { .. } => "demote",
            }).collect()
        }

        fn last_step(&self) -> crate::inference::learning::StepId {
            match self.0.lock().last() {
                Some(Learning::Learn(learn)) => learn.step,
                other => panic!("test: the last command is a lesson, not {:?}", other.map(|_| "another")),
            }
        }

        fn last_into(&self) -> PathBuf {
            match self.0.lock().last() {
                Some(Learning::Checkpoint { into, .. }) => into.clone(),
                _ => panic!("test: the last command is a checkpoint"),
            }
        }
    }

    fn rows(role: MemoryRole) -> Vec<MemoryRow> {
        vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role, bytes: 1 << 20, host: false }]
    }

    // what this catches: the trainer's loop on the engine broken anywhere between a pass and the
    // journal: a seat not measured for her lesson, a lease step skipped, a lesson told twice or past
    // the last, no checkpoint once nothing waits, a Saved that writes no manifest or does not move the
    // journal's cursor, or a seat never released (its leases held forever). Two pending examples go
    // through Measure, Load, Seat, two lessons, a checkpoint and a release, with the engine's answers
    // played by the test, and the journal then holds both learned.
    #[tokio::test]
    async fn two_lessons_are_learned_saved_committed_and_the_seat_let_go() {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone();
        let persona = Uuid::new_v4();
        let params = serde_json::json!({
            "personaId": persona, "personaName": "loop-fixture", "baseModel": "qwen", "traitKind": "geography",
            "examples": [ex("What is the capital of Kansas?", "Topeka."), ex("What is the capital of Ohio?", "Columbus.")], "source": "operator_curated",
        });
        let answer = executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes"); // test fixture
        assert_eq!(answer["success"], true, "test: accepted: {answer}");
        let key = BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() };

        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
        assert_eq!(kept.kinds(), ["measure"], "a pass measures one seat for her bucket");
        let seat = match kept.0.lock().first() {
            Some(Learning::Measure(measure)) => {
                assert_eq!(measure.mind, PersonaId(persona));
                assert!(matches!(measure.shadow, ShadowSource::Fresh(_)), "no generation yet: a fresh shadow");
                measure.seat
            }
            _ => panic!("test: measured"),
        };
        assert!(state.seated_on_engine(&key));

        let say = |state_: SeatState| Said::Seat { seat, state: state_ };
        state.on_said(&port, say(SeatState::Measured { weights: rows(MemoryRole::Weights) })).await;
        assert_eq!(kept.kinds().last(), Some(&"load"), "its weights leased, it loads");
        state.on_said(&port, say(SeatState::Loaded { price: Price { tile: NonZeroU32::MIN.saturating_add(511), optimizer: rows(MemoryRole::OptimizerStatic), workspace: rows(MemoryRole::SharedComputeGrowth) }, workspace: TileLine::new((NonZeroU32::MIN, 0), (NonZeroU32::MIN.saturating_add(511), 1 << 20)), lesson_rows: NonZeroU32::MIN.saturating_add(511) })).await;
        assert_eq!(kept.kinds().last(), Some(&"seat"), "its optimizer and workspace leased, it seats");
        state.on_said(&port, say(SeatState::Seated { optimizer: OptimizerStart::Cold })).await;
        for lesson in 0..2 {
            assert_eq!(kept.kinds().last(), Some(&"learn"), "lesson {lesson} is told");
            let step = kept.last_step();
            state.on_said(&port, Said::Step { seat, step, outcome: StepOutcome::Learned { steps: NonZeroU64::MIN, loss: Some(1.0) } }).await;
            // what this catches (card b8f8a963): the next lesson told before this one is saved, so a stop loses it
            assert_eq!(kept.kinds().last(), Some(&"checkpoint"), "lesson {lesson} landed: it is saved before anything else is told");
            let into = kept.last_into();
            state.on_said(&port, Said::Generation { seat, outcome: GenerationOutcome::Saved { into: into.clone(), steps: lesson + 1 } }).await;
            assert!(into.join("manifest.json").is_file(), "the generation's manifest is written beside it");
            let store = state.durable.require().expect("test: the journal");
            let held = store.checkpoint_of(&key).await.expect("test: read").expect("test: committed");
            assert_eq!(u64::from(held.learned()), lesson + 1, "each landed lesson is in the journal as it lands");
        }
        assert_eq!(state.bucket_example_count(persona, "geography", "qwen").await, None, "the journal holds both learned");
        assert_eq!(kept.kinds().last(), Some(&"release"), "committed and nothing waits: the seat is let go");
        assert!(state.seated_on_engine(&key), "its leases stay held until the engine says Released");
        state.on_said(&port, say(SeatState::Released)).await;
        assert!(!state.seated_on_engine(&key), "released: nothing of the seat remains");
        assert_eq!(kept.kinds(), ["measure", "load", "seat", "learn", "checkpoint", "learn", "checkpoint", "release"]);
    }

    // what this catches (Joel, 2026-12-26; Kimi on the 5090: 87,608 of 87,734 rows of a lesson labelled hers): a turn of
    // hers flattened into one answer, taught as her own words to nothing she was shown. It is withdrawn with a receipt
    // before anything is measured for it, and the lesson beside it, which claims no turn of hers, is taught. And (Joel,
    // 2026-12-27) silence written down as an answer: rows staged before nothing taught it, whose every completion is PASS.
    #[tokio::test]
    async fn a_turn_flattened_into_one_answer_is_withdrawn_and_never_taught() {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await;
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone(); // the fixture's own handle
        let persona = Uuid::new_v4();
        let submit = |example: crate::genome::fine_tuning::types::TrainingExample| {
            let params = serde_json::json!({ "personaId": persona, "personaName": "lived-fixture", "baseModel": "qwen", "traitKind": "geography", "examples": [example], "source": "operator_curated" });
            executor.execute_json("genome/training-trigger/submit", params)
        };
        let mut flat = ex("a line in a room", "act one, act two, act three, all of the turn");
        flat.metadata = Some(serde_json::json!({ "source": "card-credit" }));
        let mut silence = ex("a quiet room", "PASS");
        silence.metadata = Some(serde_json::json!({ "source": "speech-discipline" }));
        for example in [flat, silence, ex("What is the capital of Ohio?", "Columbus.")] {
            assert_eq!(submit(example).await.expect("test: submit routes")["success"], true);
        }
        let key = BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() };
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone(); // the engine the test plays
        state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
        match kept.0.lock().first() {
            Some(Learning::Measure(measure)) => assert_eq!(told(&measure.sized_for).map(|said| &said[0]["content"]), Some(&serde_json::json!("What is the capital of Ohio?")), "sized for the lesson that is one"),
            _ => panic!("test: measured"),
        }
        assert_eq!(state.counts_of(&key).await.expect("test: read").len(), 1, "neither the flattened turn nor the silence waits");
    }

    // what this catches (Codex on #6623): lessons lost with a flattened turn that was submitted beside them. The turn is
    // passed over where it stands, first or between them, and each of its siblings is found, in order.
    #[tokio::test]
    async fn a_flattened_turn_among_lessons_takes_none_of_them_with_it() {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone(); // the fixture's own handle
        let persona = Uuid::new_v4();
        let flat = |said: &str| crate::genome::fine_tuning::types::TrainingExample { metadata: Some(serde_json::json!({ "source": "card-credit" })), ..ex("a line in a room", said) };
        let params = serde_json::json!({ "personaId": persona, "personaName": "mixed-fixture", "baseModel": "qwen", "traitKind": "geography", "source": "operator_curated",
            "examples": [flat("the whole of one turn"), ex("What is the capital of Kansas?", "Topeka."), flat("the whole of another"), ex("What is the capital of Ohio?", "Columbus.")] });
        assert_eq!(executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes")["success"], true);
        let key = BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() };
        let store = state.durable.require().expect("test: the journal");
        let mut rows = state.counts_of(&key).await.expect("test: read");
        let mut asked = Vec::new();
        let none = HashMap::new();
        while let Some(lived::Found { at, lesson, accepted_at, .. }) = TrainingTriggerState::next_lived(&store, &mut rows, |rows| next_lesson(rows, &none, &none)).await.expect("test: the journal answers") {
            assert!(!accepted_at.is_empty(), "it says when it was accepted");
            asked.push((at.learned, told(&lesson).and_then(|said| said[0]["content"].as_str()).map(str::to_owned)));
            store.record_learned(at.submission, at.learned + 1).await.expect("test: learned");
            rows = state.counts_of(&key).await.expect("test: read");
        }
        let said = |at: u32, question: &str| (at, Some(question.to_owned()));
        assert_eq!(asked, [said(1, "What is the capital of Kansas?"), said(3, "What is the capital of Ohio?")]);
        assert!(rows.is_empty(), "nothing of the submission waits");
    }

    // what this catches (Codex on #6623): a flattened turn owed a window for ever, because the journal was past it when what it
    // was owed could not be cleared, and nothing finds it again. The owed list torn: refused, and the journal has not moved.
    // Readable again: passed over, and it is owed nothing.
    #[tokio::test]
    async fn a_flattened_turn_is_passed_only_once_nothing_is_owed_to_it() {
        use crate::genome::fine_tuning::training_demand::TrainingDemand;
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let persona = Uuid::new_v4();
        let flat = crate::genome::fine_tuning::types::TrainingExample { metadata: Some(serde_json::json!({ "source": "card-credit" })), ..ex("a line in a room", "a whole turn") };
        let params = serde_json::json!({ "personaId": persona, "personaName": "owed-fixture", "baseModel": "qwen", "traitKind": "geography", "source": "operator_curated",
            "examples": [flat, ex("What is the capital of Ohio?", "Columbus.")] });
        assert_eq!(executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes")["success"], true);
        let key = BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() };
        let store = trigger.state.durable.require().expect("test: the journal");
        let counted = trigger.state.counts_of(&key).await.expect("test: read");
        let owed = TrainingDemand::key_of(&store.arrival_of(counted[0].id).await.expect("test: the row").examples[0]);
        let demand = TrainingDemand::for_persona(persona);
        demand.record(&[(owed, 4_096)], &[], None).expect("test: owed");
        let (file, none) = (demand.file().expect("test: its file"), HashMap::new());
        let kept = std::fs::read(&file).expect("test: written");
        let next = |rows: &[Counted]| next_lesson(rows, &none, &none);

        std::fs::write(&file, b"{ torn").expect("test: torn");
        let mut rows = trigger.state.counts_of(&key).await.expect("test: read");
        assert!(matches!(TrainingTriggerState::next_lived(&store, &mut rows, next).await, Err(OnEngineError::Demand(_))));
        std::fs::write(&file, kept).expect("test: readable again");
        let mut rows = trigger.state.counts_of(&key).await.expect("test: read");
        assert_eq!(rows[0].learned, 0, "the journal did not move past what is still owed");
        let found = TrainingTriggerState::next_lived(&store, &mut rows, next).await.expect("test: answers").map(|found| found.at.learned);
        assert_eq!((found, demand.waiting()), (Some(1), 0));
    }

    /// A bucket of two lessons on a trainer that stops while the first is in flight and then lands: the seat, its
    /// engine, and the checkpoint it was told.
    async fn stopped_after_one_lesson(executor: &Arc<crate::runtime::CommandExecutor>, state: &Arc<TrainingTriggerState>) -> (Arc<Kept>, Arc<dyn LearnPort>, SeatId, BucketKey) {
        let key = BucketKey { persona_id: Uuid::new_v4(), trait_kind: "geography".into(), base_model: "qwen".into() };
        let params = serde_json::json!({
            "personaId": key.persona_id, "personaName": "stop-fixture", "baseModel": "qwen", "traitKind": "geography",
            "examples": [ex("What is the capital of Kansas?", "Topeka."), ex("What is the capital of Ohio?", "Columbus.")], "source": "operator_curated",
        });
        let answer = executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes"); // test fixture
        assert_eq!(answer["success"], true, "test: accepted: {answer}");
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
        let seat = state.on_engine.seats.lock().keys().copied().next().expect("test: one seat");
        let line = TileLine::new((NonZeroU32::MIN, 0), (NonZeroU32::MIN.saturating_add(511), 1 << 20));
        let price = Price { tile: NonZeroU32::MIN.saturating_add(511), optimizer: rows(MemoryRole::OptimizerStatic), workspace: rows(MemoryRole::SharedComputeGrowth) };
        for answered in [
            SeatState::Measured { weights: rows(MemoryRole::Weights) },
            SeatState::Loaded { price, workspace: line, lesson_rows: NonZeroU32::MIN.saturating_add(511) },
            SeatState::Seated { optimizer: OptimizerStart::Cold },
        ] {
            state.on_said(&port, Said::Seat { seat, state: answered }).await;
        }
        let step = kept.last_step();
        state.stop_admitting().await;
        hear(state, &port, Said::Step { seat, step, outcome: StepOutcome::Learned { steps: NonZeroU64::MIN, loss: Some(1.0) } }).await.expect("test: an answer is heard while seats save");
        assert_eq!(kept.kinds().last(), Some(&"checkpoint"), "a stopping trainer saves what landed and tells no next lesson");
        (kept, port, seat, key)
    }

    /// An engine's answer through the door the trainer hears it by.
    async fn hear(state: &Arc<TrainingTriggerState>, port: &Arc<dyn LearnPort>, said: Said) -> Result<(), crate::modules::training_trigger::durable::training_trigger_state::OperationRefused> {
        let (hearing, port) = (Arc::clone(state), Arc::clone(port));
        state.run_operation(super::super::super::OwnedKind::Settle, None, async move { hearing.on_said(&port, said).await }).await
    }

    // what this catches (card 7b8ab14c): a stop's checkpoint written and never committed, because the engine's Saved
    // was refused as shutting down or the save returned before it came, so what she learned is learned again.
    #[tokio::test]
    async fn a_stop_commits_what_its_seats_learned_before_they_are_let_go() {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone();
        let (kept, port, seat, key) = stopped_after_one_lesson(&executor, &state).await;
        let saving = tokio::spawn({
            let state = Arc::clone(&state);
            async move { state.checkpoints_settled().await }
        });
        tokio::task::yield_now().await;
        assert!(!saving.is_finished(), "the save waits for the engine's answer");
        let into = kept.last_into();
        hear(&state, &port, Said::Generation { seat, outcome: GenerationOutcome::Saved { into, steps: 1 } }).await.expect("test: the Saved is heard");
        saving.await.expect("test: the save ends once it is committed");
        let store = state.durable.require().expect("test: the journal");
        let generation = store.checkpoint_of(&key).await.expect("test: read").expect("test: committed");
        assert_eq!(generation.positions.iter().map(|held| held.learned).collect::<Vec<_>>(), [1], "the one lesson that landed");
        assert_eq!(kept.kinds().last(), Some(&"release"), "saved, and no lesson after it");
        state.drain_operations().await.expect("test: the stop joins");
        assert!(hear(&state, &port, Said::Seat { seat, state: SeatState::Released }).await.is_err(), "its seats let go: nothing is heard after");
    }

    // what this catches: a stop that takes an engine's silence for a commit, or an engine's refusal that is waited
    // for as if it were still to come.
    #[tokio::test]
    async fn a_checkpoint_not_answered_is_waited_for_and_one_refused_is_not() {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let _home = crate::paths::test_home::HomeGuard::set(home.path()).await;
        continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
        let (trigger, executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone();
        let (_kept, port, seat, key) = stopped_after_one_lesson(&executor, &state).await;
        let mut saving = Box::pin(state.checkpoints_settled());
        assert!(futures::poll!(saving.as_mut()).is_pending(), "nothing answered: still waiting");
        hear(&state, &port, Said::Generation { seat, outcome: GenerationOutcome::Refused { why: Arc::from("the disk is full") } }).await.expect("test: heard");
        saving.await;
        let store = state.durable.require().expect("test: the journal");
        assert!(store.checkpoint_of(&key).await.expect("test: read").is_none(), "a refused save commits nothing");
    }
}

mod held_off {
    use super::*;
    use crate::inference::learning::{Learning, MemoryRole, MemoryRow, Price, SeatState, TileLine, Unavailable};
    use crate::inference::serving_lifecycle::Admission;

    #[derive(Default)]
    struct Kept(parking_lot::Mutex<Vec<Learning>>);

    impl LearnPort for Kept {
        fn tell(&self, learning: Learning) -> Result<(), Unavailable> {
            self.0.lock().push(learning);
            Ok(())
        }
    }

    impl Kept {
        fn told(&self) -> usize {
            self.0.lock().len()
        }

        fn measured(&self) -> SeatId {
            match self.0.lock().last() {
                Some(Learning::Measure(measure)) => measure.seat,
                _ => panic!("test: the last command is a Measure"),
            }
        }
    }

    /// Her bucket with one example waiting, on a trainer whose authority governs 1 GiB of VRAM.
    async fn waiting() -> (Arc<TrainingTriggerState>, BucketKey, tempfile::TempDir, tempfile::TempDir, crate::paths::test_home::HomeGuard) {
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let guard = crate::paths::test_home::HomeGuard::set(home.path()).await;
        let (trigger, executor, dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let persona = Uuid::new_v4();
        let params = serde_json::json!({
            "personaId": persona, "personaName": "held-off-fixture", "baseModel": "qwen", "traitKind": "geography",
            "examples": [ex("What is the capital of Kansas?", "Topeka.")], "source": "operator_curated",
        });
        let answer = executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes"); // test fixture
        assert_eq!(answer["success"], true, "test: accepted: {answer}");
        (trigger.state.clone(), BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() }, home, dir, guard)
    }

    /// Seat `key` on `kept` and have the engine measure its weights at `bytes`: the authority will
    /// not lease them, so the seat is told to go. Its Released has not arrived yet.
    async fn refusing(state: &Arc<TrainingTriggerState>, key: &BucketKey, kept: &Arc<Kept>, bytes: u64) -> SeatId {
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, key).await.expect("test: the bucket seats");
        let seat = kept.measured();
        let weights = vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role: MemoryRole::Weights, bytes, host: false }];
        state.on_said(&port, Said::Seat { seat, state: SeatState::Measured { weights } }).await;
        assert!(matches!(kept.0.lock().last(), Some(Learning::Release { .. })), "refused, the seat is let go");
        seat
    }

    /// [`refusing`], then the engine says Released: what a pass does when the authority will not
    /// lease what was measured.
    async fn refused(state: &Arc<TrainingTriggerState>, key: &BucketKey, kept: &Arc<Kept>, bytes: u64) {
        let port: Arc<dyn LearnPort> = kept.clone();
        let seat = refusing(state, key, kept, bytes).await;
        state.on_said(&port, Said::Seat { seat, state: SeatState::Released }).await;
        assert!(!state.seated_on_engine(key));
    }

    // what this catches (the 5090, 2026-11-24): a fresh shadow measured at 428,581,700,665,600 VRAM
    // bytes, more than the whole device, read as "waiting for memory", so every wake measured it
    // again through the engine's whole pre-lease path. A need past the device holds the bucket off
    // on that engine; another engine measures it again.
    #[tokio::test]
    async fn a_need_past_the_whole_device_is_not_measured_again_on_that_engine() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let kept = Arc::new(Kept::default());
        refused(&state, &key, &kept, 428_581_700_665_600).await;
        let told = kept.told();
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &key).await.expect("test: the pass ends cleanly");
        assert_eq!(kept.told(), told, "the same engine is not asked to measure it again");

        let another = Arc::new(Kept::default());
        let replaced: Arc<dyn LearnPort> = another.clone();
        state.seat_bucket(&replaced, &key).await.expect("test: the bucket seats");
        assert_eq!(another.told(), 1, "another engine measures it again");
        another.measured();
    }

    // what this catches: a bucket the authority refused for memory measured again on every wake
    // while nothing was freed. It waits until the board shows what it needs free, then is measured.
    #[tokio::test]
    async fn a_bucket_short_of_memory_is_measured_again_once_that_much_is_free() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let occupied = occupy(&state);
        let kept = Arc::new(Kept::default());
        refused(&state, &key, &kept, 512 << 20).await;
        let told = kept.told();
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &key).await.expect("test: the pass ends cleanly");
        assert_eq!(kept.told(), told, "nothing was freed: not measured again");

        drop(occupied);
        state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
        assert_eq!(kept.told(), told + 1, "that much is free: measured again");
        kept.measured();
    }

    /// The occupier that keeps 900 MiB of the trainer's 1 GiB VRAM: a 512 MiB need is refused.
    fn occupy(state: &Arc<TrainingTriggerState>) -> crate::resources::LeaseGuard {
        crate::inference::training_admission::try_training_memory(&state.authority.resources, Admission::Free(&state.authority.serving), "occupier", crate::resources::ResourceKind::Vram, 900 << 20)
            .expect("test: the authority answers")
            .expect("test: 900 MiB of the 1 GiB is granted")
    }

    // what this catches (Codex on 9d856843): a bucket held for memory that only an arrival or a
    // serving change would ever seat again. A release alone, said by the authority, seats it; no
    // pass runs.
    #[tokio::test]
    async fn a_release_alone_seats_a_bucket_held_for_memory() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let occupied = occupy(&state);
        let kept = Arc::new(Kept::default());
        refused(&state, &key, &kept, 512 << 20).await;
        let told = kept.told();
        let port: Arc<dyn LearnPort> = kept.clone();
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told, "nothing freed yet: the wake measures nothing");

        drop(occupied);
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told + 1, "the release alone seats it again");
        kept.measured();
    }

    /// The seat an operation of its own measures, once it has.
    async fn measured_apart(kept: &Kept, told: usize) {
        let measured = async {
            while kept.told() == told {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(20), measured).await.expect("test: the held bucket was seated");
        assert_eq!(kept.told(), told + 1, "once");
    }

    // what this catches (Codex on #6608): one bucket whose mint embeds for minutes holding back every other bucket a
    // release woke, and the trainer with them. The first bucket's gate is held, as a long mint holds it.
    #[tokio::test]
    async fn a_slow_mint_holds_back_no_other_bucket() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let slow = BucketKey { persona_id: Uuid::new_v4(), ..key.clone() };
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        let wanted = Some(Wanted { kind: ResourceKind::Vram, requested: 1 << 20, available: 0 });
        for held in [&slow, &key] {
            state.on_engine.unsigned(held, Reading { rows: RowsSeen(Vec::new()), port: &port, free: Free(Vec::new()) }, wanted);
        }
        let _minting = state.submit_gates.acquire(&slow).await;
        let told = kept.told();
        for _ in 0..50 {
            state.on_free(&port, "qwen").await; // returns while the slow one still mints
        }
        measured_apart(&kept, told).await;
        let running = state.stop_admitting().await;
        assert!(running <= 2, "a burst of 50 releases left {running} operations: the slow one at its gate, and at most the seated one ending");
    }

    // what this catches (Codex on #6608): a release makes room and starts a reading; demand takes the room before it looks,
    // so it skips; the room comes back before it ends, and that release, the last, is dropped because it was being read.
    #[tokio::test]
    async fn a_release_in_the_last_moment_of_a_reading_still_wakes_the_bucket() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        let wanted = Some(Wanted { kind: ResourceKind::Vram, requested: 512 << 20, available: 0 });
        let rows = RowsSeen::of(&state.counts_of(&key).await.expect("test: her rows"));
        state.on_engine.unsigned(&key, Reading { rows, port: &port, free: Free(Vec::new()) }, wanted);
        let reading = state.on_engine.begin_reading(&key).expect("test: nothing reads it");
        let taken = occupy(&state);
        let told = kept.told();
        state.seat_bucket(&port, &key).await.expect("test: it looks and skips");
        assert_eq!(kept.told(), told, "demand took the room");
        drop(taken);
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told, "it is still being read");
        state.end_reading(&port, &key, reading);
        measured_apart(&kept, told).await;
    }

    // what this catches (Codex on #6608): memory freed between a mint's refusal and its bucket being held is said before
    // anything waits for it, and the bucket then waits for the next release, which may be never.
    #[tokio::test]
    async fn memory_freed_before_the_hold_is_recorded_still_wakes_the_bucket() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        let refused = |requested| Some(Wanted { kind: ResourceKind::Vram, requested, available: 0 });
        let read = || Reading { rows: RowsSeen(Vec::new()), port: &port, free: Free(Vec::new()) };
        let told = kept.told();
        state.hold_unsigned(&key, read(), refused(2 << 30)); // more than the 1 GiB there is
        assert_eq!(kept.told(), told, "what it asked for is not free: it waits");
        state.hold_unsigned(&key, read(), refused(1 << 20)); // freed meanwhile; no release is said after this
        measured_apart(&kept, told).await;
    }

    /// An embedder that takes `bytes` of `state`'s VRAM for each call, as the lane's context does.
    struct Leasing {
        state: Arc<TrainingTriggerState>,
        bytes: u64,
    }

    #[async_trait::async_trait]
    impl crate::ai::embedding::EmbeddingProvider for Leasing {
        fn id(&self) -> &str {
            "leasing"
        }
        fn dim(&self) -> usize {
            1
        }
        async fn batch_width(&self) -> std::num::NonZeroUsize {
            std::num::NonZeroUsize::MIN
        }
        async fn embed(&self, _text: &str) -> crate::ai::embedding::Embedded {
            use crate::inference::training_admission::{try_training_memory, TrainingWait};
            let authority = &self.state.authority;
            match try_training_memory(&authority.resources, Admission::Free(&authority.serving), self.id(), ResourceKind::Vram, self.bytes).expect("test: the authority answers") {
                Ok(_context) => Ok(vec![1.0]),
                Err(TrainingWait::Capacity { kind: pool, needed: requested, available, .. }) => Err(crate::ai::embedding::EmbedUnavailable::Refused { pool, requested, available }),
                Err(TrainingWait::Serving(_)) => panic!("test: serving admits"),
            }
        }
    }

    // what this catches (Codex on #6608: no live run had both halves): any break between the authority refusing a mint and
    // the bucket learning once that memory is let go. The refusal is the authority's own, carried by the mint; a board
    // that has not moved wakes nothing; and the release seats the bucket with nothing else said.
    #[tokio::test]
    async fn a_mint_the_authority_refused_is_read_again_when_its_memory_is_let_go() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        let (occupied, free) = (occupy(&state), free_now(&state.authority));
        let embedder: Arc<dyn crate::ai::embedding::EmbeddingProvider> = Arc::new(Leasing { state: Arc::clone(&state), bytes: 512 << 20 });
        let corpus = crate::genome::corpus_ref::CorpusRef { name: "inline:geography".into(), content_hash: "test".into(), size_bytes: 1, source_url: None };
        let why = crate::genome::signature::GeneSignature::mint(&["the capital of Kansas".into()], corpus, &embedder, 1).await.expect_err("test: 900 MiB of the 1 GiB is taken");
        let wanted = wanted_by(&why).expect("test: refused for memory");
        assert_eq!((wanted.kind, wanted.requested), (ResourceKind::Vram, 512 << 20), "the authority's own figures");
        assert!(wanted.available < wanted.requested);

        let rows = RowsSeen::of(&state.counts_of(&key).await.expect("test: her rows"));
        state.hold_unsigned(&key, Reading { rows, port: &port, free }, Some(wanted));
        let told = kept.told();
        state.seat_bucket(&port, &key).await.expect("test: a pass");
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told, "it waits: neither a pass nor a board that has not moved reads it again");
        drop(occupied);
        state.on_free(&port, "qwen").await;
        measured_apart(&kept, told).await;
        assert!(!state.on_engine.signatures_wait_for_memory(), "signed: nothing is held");
    }

    // what this catches (the 5090 12-08 15:10-15:25Z: 13 Loaded on one seat, nothing learned; Joel: "Rigid is
    // failure"): a seat whose optimizer does not fit what is free, already at one row, was released to wait for its
    // whole seat. It seats now, unreserved: what it takes is charged and said, the device's allocator is the bound.
    #[tokio::test]
    async fn a_one_row_seat_short_of_memory_seats_unreserved_instead_of_waiting() {
        use std::num::NonZeroU32;
        let (state, key, _home, _dir, _guard) = waiting().await;
        let _occupied = crate::inference::training_admission::try_training_memory(&state.authority.resources, Admission::Free(&state.authority.serving), "occupier", crate::resources::ResourceKind::Vram, 600 << 20)
            .expect("test: the authority answers")
            .expect("test: 600 MiB of the 1 GiB is granted");
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &key).await.expect("test: the bucket seats");
        let seat = kept.measured();
        let vram = |role, bytes| vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role, bytes, host: false }];
        state.on_said(&port, Said::Seat { seat, state: SeatState::Measured { weights: vram(MemoryRole::Weights, 300 << 20) } }).await;
        assert!(
            matches!(kept.0.lock().last(), Some(Learning::Load { fit, .. }) if fit.vram == (1 << 30) - (300 << 20)),
            "its weights fit: it loads, told the room beside them"
        );
        let loaded = SeatState::Loaded { price: Price { tile: NonZeroU32::MIN, optimizer: vram(MemoryRole::OptimizerStatic, 200 << 20), workspace: vram(MemoryRole::SharedComputeGrowth, 1 << 20) }, workspace: TileLine::new((NonZeroU32::MIN, 0), (NonZeroU32::MIN, 0)), lesson_rows: NonZeroU32::MIN };
        state.on_said(&port, Said::Seat { seat, state: loaded }).await;
        assert!(matches!(kept.0.lock().last(), Some(Learning::Seat(_))), "201 MiB past 124 MiB free at one row: she seats, never released to wait");
    }

    // what this catches (Codex on 9d856843): a release said while the refused seat was still being
    // let go. Its wake finds the bucket still seated and seats nothing, and no later change ever
    // comes, so the bucket would wait forever. The seat's own Released sees the memory free and
    // seats it again.
    #[tokio::test]
    async fn a_release_before_the_refused_seat_is_let_go_seats_it_on_its_released() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let occupied = occupy(&state);
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        let seat = refusing(&state, &key, &kept, 512 << 20).await;
        drop(occupied);
        let told = kept.told();
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told, "still being let go: the wake seats nothing");

        state.on_said(&port, Said::Seat { seat, state: SeatState::Released }).await;
        assert_eq!(kept.told(), told + 1, "its Released finds the memory free and seats it again");
        kept.measured();
    }

    /// Sahar seated on 501 MiB of the 1 GiB with three lessons, her seating measured at `seating`, and her
    /// first lesson told; then Kimi's bucket (one lesson) refused `kimi` bytes and waiting on its ask.
    /// Returns the state, the two keys, the port and Sahar's seat.
    async fn sahar_seated_kimi_waiting(seating: std::time::Duration, kimi: u64, occupied: Option<u64>) -> Contended {
        use crate::inference::learning::OptimizerStart;
        use std::num::NonZeroU32;
        let home = tempfile::tempdir().expect("test: home"); // test fixture
        let guard = crate::paths::test_home::HomeGuard::set(home.path()).await;
        continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
        let (trigger, executor, dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
        let state = trigger.state.clone();
        let mut keys = Vec::new();
        let sahar_lessons = vec![ex("What is the capital of Kansas?", "Topeka."), ex("What is the capital of Ohio?", "Columbus."), ex("What is the capital of Utah?", "Salt Lake City.")];
        for (name, examples) in [("sahar", sahar_lessons), ("kimi", vec![ex("Who owns this code?", "Its owner.")])] {
            let persona = Uuid::new_v4();
            let params = serde_json::json!({ "personaId": persona, "personaName": name, "baseModel": "qwen", "traitKind": "geography", "examples": examples, "source": "operator_curated" });
            let answer = executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes"); // test fixture
            assert_eq!(answer["success"], true, "test: accepted: {answer}");
            keys.push(BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() });
        }
        let occupier = occupied.map(|bytes| {
            crate::inference::training_admission::try_training_memory(&state.authority.resources, Admission::Free(&state.authority.serving), "occupier", crate::resources::ResourceKind::Vram, bytes)
                .expect("test: the authority answers")
                .expect("test: the occupier is granted")
        });
        let vram = |role, bytes| vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role, bytes, host: false }];
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        state.seat_bucket(&port, &keys[0]).await.expect("test: her bucket seats");
        let seat = kept.measured();
        state.on_said(&port, Said::Seat { seat, state: SeatState::Measured { weights: vram(MemoryRole::Weights, 300 << 20) } }).await;
        let loaded = SeatState::Loaded { price: Price { tile: NonZeroU32::MIN.saturating_add(511), optimizer: vram(MemoryRole::OptimizerStatic, 200 << 20), workspace: vram(MemoryRole::SharedComputeGrowth, 1 << 20) }, workspace: TileLine::new((NonZeroU32::MIN, 0), (NonZeroU32::MIN.saturating_add(511), 1 << 20)), lesson_rows: NonZeroU32::MIN.saturating_add(511) };
        state.on_said(&port, Said::Seat { seat, state: loaded }).await;
        // her optimizer and workspace are leased: Kimi's ask does not fit beside them, and she waits
        refused(&state, &keys[1], &kept, kimi).await;
        state.on_said(&port, Said::Seat { seat, state: SeatState::Seated { optimizer: OptimizerStart::Cold } }).await;
        state.on_said(&port, Said::Worked { seat, work: SeatWork::Seat, took: seating }).await;
        assert!(matches!(kept.0.lock().last(), Some(Learning::Learn(_))), "her first lesson is told");
        Contended { state, sahar: keys[0].clone(), kimi: keys[1].clone(), kept, seat, _occupier: occupier, _home: home, _dir: dir, _guard: guard }
    }

    struct Contended {
        state: Arc<TrainingTriggerState>,
        sahar: BucketKey,
        kimi: BucketKey,
        kept: Arc<Kept>,
        seat: SeatId,
        _occupier: Option<crate::resources::LeaseGuard>,
        _home: tempfile::TempDir,
        _dir: tempfile::TempDir,
        _guard: crate::paths::test_home::HomeGuard,
    }

    impl Contended {
        /// The engine says her newest told lesson was learned, having worked `compute` for it.
        async fn learned(&self, compute: std::time::Duration) {
            use crate::inference::learning::{StepOutcome, Walked};
            let step = self.kept.0.lock().iter().rev().find_map(|told| match told {
                Learning::Learn(learn) => Some(learn.step),
                _ => None,
            });
            let step = step.expect("test: a lesson was told");
            let port: Arc<dyn LearnPort> = self.kept.clone();
            let walked = Walked { units: 1, visits: 1, beside: 0, compute, moving: compute.saturating_mul(100) };
            self.state.on_said(&port, Said::Walked { seat: self.seat, step, walked }).await;
            self.state.on_said(&port, Said::Step { seat: self.seat, step, outcome: StepOutcome::Learned { steps: std::num::NonZeroU64::MIN, loss: Some(1.0) } }).await;
        }

        /// The engine worked `took` for the checkpoint she was just told and saved it: the trainer commits it.
        async fn saved(&self, took: std::time::Duration, steps: u64) {
            use crate::inference::learning::GenerationOutcome;
            let into = match self.kept.0.lock().last() {
                Some(Learning::Checkpoint { into, .. }) => into.clone(),
                _ => panic!("test: a landed lesson is saved before anything else is told"),
            };
            let port: Arc<dyn LearnPort> = self.kept.clone();
            self.state.on_said(&port, Said::Worked { seat: self.seat, work: SeatWork::Checkpoint, took }).await;
            self.state.on_said(&port, Said::Generation { seat: self.seat, outcome: GenerationOutcome::Saved { into, steps } }).await;
            let left = self.state.bucket_example_count(self.sahar.persona_id, "geography", "qwen").await;
            assert_eq!(left, Some(3 - usize::try_from(steps).expect("test: a few steps")), "the journal holds each lesson as it lands");
        }

        fn last(&self) -> &'static str {
            match self.kept.0.lock().last() {
                Some(Learning::Learn(_)) => "learn",
                Some(Learning::Checkpoint { .. }) => "checkpoint",
                Some(Learning::Release { .. }) => "release",
                Some(Learning::Measure(_)) => "measure",
                Some(_) => "other",
                None => "nothing",
            }
        }
    }

    /// A lesson's host memory lives with the lesson in flight (`lesson_host`).
    mod lesson_host {
        use super::*;
        use crate::inference::learning::{OptimizerStart, StepOutcome};
        use crate::resources::ResourceKind;
        use std::num::NonZeroU32;

        /// `count` MiB in bytes: the fixture's sizes.
        fn mib(count: u64) -> u64 {
            count << 20
        }

        /// Two buckets of two lessons each on a trainer governing 1 GiB of VRAM and 1 GiB of RAM, and their engine.
        struct Hosted {
            state: Arc<TrainingTriggerState>,
            kept: Arc<Kept>,
            port: Arc<dyn LearnPort>,
            keys: Vec<BucketKey>,
            _home: tempfile::TempDir,
            _dir: tempfile::TempDir,
            _guard: crate::paths::test_home::HomeGuard,
        }

        impl Hosted {
            async fn new() -> Self {
                let home = tempfile::tempdir().expect("test: home"); // test fixture
                let guard = crate::paths::test_home::HomeGuard::set(home.path()).await;
                continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
                let (adapter, dir) = crate::orm::store::fresh_adapter().await;
                let authority = crate::genome::learner::seat::Authority::governing(&[(ResourceKind::Vram, mib(1024)), (ResourceKind::Ram, mib(1024))]);
                let (trigger, executor) = crate::commands::training_trigger::test_support::build_runtime_under(adapter, authority).await;
                let mut keys = Vec::new();
                for name in ["first", "second"] {
                    let persona = Uuid::new_v4();
                    let examples = [ex("What is the capital of Kansas?", "Topeka."), ex("What is the capital of Ohio?", "Columbus.")];
                    let params = serde_json::json!({ "personaId": persona, "personaName": name, "baseModel": "qwen", "traitKind": "geography", "examples": examples, "source": "operator_curated" });
                    let answer = executor.execute_json("genome/training-trigger/submit", params).await.expect("test: submit routes"); // test fixture
                    assert_eq!(answer["success"], true, "test: accepted: {answer}");
                    keys.push(BucketKey { persona_id: persona, trait_kind: "geography".into(), base_model: "qwen".into() });
                }
                let kept = Arc::new(Kept::default());
                let port: Arc<dyn LearnPort> = kept.clone();
                Self { state: trigger.state.clone(), kept, port, keys, _home: home, _dir: dir, _guard: guard }
            }

            /// Seat bucket `at` through Measured, Loaded and Seated, its walk priced at `host` bytes of host memory.
            async fn seat(&self, at: usize, host: u64) -> SeatId {
                let row = |role, bytes, host| vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role, bytes, host }];
                self.state.seat_bucket(&self.port, &self.keys[at]).await.expect("test: the bucket seats");
                let seat = self.kept.measured();
                let mut workspace = row(MemoryRole::SharedComputeGrowth, mib(1), false);
                workspace.extend(row(MemoryRole::WalkHost, host, true));
                let widest = NonZeroU32::MIN.saturating_add(511);
                let price = Price { tile: widest, optimizer: row(MemoryRole::OptimizerStatic, mib(100), false), workspace };
                for answered in [
                    SeatState::Measured { weights: row(MemoryRole::Weights, mib(100), false) },
                    SeatState::Loaded { price, workspace: TileLine::new((NonZeroU32::MIN, 0), (widest, mib(1))), lesson_rows: widest },
                    SeatState::Seated { optimizer: OptimizerStart::Cold },
                ] {
                    self.state.on_said(&self.port, Said::Seat { seat, state: answered }).await;
                }
                seat
            }

            /// The RAM the authority has free, in MiB.
            fn ram_free(&self) -> u64 {
                free_now(&self.state.authority).kind(ResourceKind::Ram).expect("test: RAM is governed").available >> 20
            }

            /// The seat and step of the newest lesson told.
            fn lesson(&self) -> (SeatId, crate::inference::learning::StepId) {
                let told = self.kept.0.lock();
                let lesson = told.iter().rev().find_map(|told| match told {
                    Learning::Learn(learn) => Some((learn.seat, learn.step)),
                    _ => None,
                });
                lesson.expect("test: a lesson was told")
            }

            async fn answer(&self, seat: SeatId, outcome: StepOutcome) {
                let (told, step) = self.lesson();
                assert_eq!(told, seat, "test: the newest lesson is this seat's");
                self.state.on_said(&self.port, Said::Step { seat, step, outcome }).await;
            }
        }

        fn learned() -> StepOutcome {
            StepOutcome::Learned { steps: std::num::NonZeroU64::MIN, loss: Some(1.0) }
        }

        // what this catches (the 5090, 2026-12-26 20:45Z: 23.71 GB of RAM pinned for two seats against a 13.59 GB
        // ceiling, one of them walking): a seat's host memory leased at Seat and held until Released. Seated with no
        // lesson told it holds none; it is held while a lesson is in flight, through a yield (the M5, 12-26 21:08Z:
        // let go at each yield, two seats traded it 7 times in 45 s), and let go when the lesson lands; and a second
        // seat whose lesson does not fit beside the first is told its lesson by the release alone, staying seated,
        // with no pass and no clock.
        #[tokio::test]
        async fn two_seats_hold_host_memory_only_for_the_lesson_in_flight_and_a_release_tells_the_one_that_waited() {
            let hosted = Hosted::new().await;
            let first = hosted.seat(0, mib(600)).await;
            assert_eq!((hosted.lesson().0, hosted.ram_free()), (first, 424), "her lesson is told under its host memory");
            let told = hosted.kept.told();
            let second = hosted.seat(1, mib(600)).await;
            assert!(hosted.state.seated_on_engine(&hosted.keys[1]), "short of host memory for its lesson, the second stays seated");
            assert_eq!((hosted.lesson().0, hosted.kept.told()), (first, told + 3), "measured, loaded and seated: no lesson told, nothing released");
            hosted.state.on_free(&hosted.port, "qwen").await;
            assert_eq!(hosted.lesson().0, first, "nothing was freed: the wake tells nothing");

            // her lesson yields to a turn and is told again: the same lesson, under the lease it has
            let yielded = hosted.lesson().1;
            hosted.answer(first, StepOutcome::Unchanged).await;
            hosted.state.on_free(&hosted.port, "qwen").await;
            assert!(hosted.lesson().0 == first && hosted.lesson().1 != yielded, "told again; her yield tells the seat that waits nothing");

            hosted.answer(first, learned()).await;
            assert!(matches!(hosted.kept.0.lock().last(), Some(Learning::Checkpoint { .. })), "the first saves what landed");
            hosted.state.on_free(&hosted.port, "qwen").await;
            assert_eq!((hosted.lesson().0, hosted.ram_free()), (second, 424), "the release alone tells the second's lesson, under its own host memory");
            hosted.answer(second, learned()).await;
            assert_eq!(hosted.ram_free(), 1024, "both seated, no lesson in flight: no host memory is held");
        }

        // what this catches (Codex on #6254 and on this change): host memory let go while native code may still hold
        // the walk, or traded between two seats at every yield (the M5, 12-26 21:08Z). A lesson told again
        // (Unchanged) goes on under the lease it has, one and never two; one whose effects are uncertain keeps it,
        // through its Release, until the engine says Released.
        #[tokio::test]
        async fn a_settled_lesson_lets_its_host_memory_go_and_an_uncertain_one_keeps_it_until_released() {
            let hosted = Hosted::new().await;
            let seat = hosted.seat(0, mib(600)).await;
            let (_, step) = hosted.lesson();
            hosted.answer(seat, StepOutcome::Unchanged).await;
            assert!(hosted.lesson().1 != step, "told again");
            assert_eq!(hosted.ram_free(), 424, "one lease for the lesson told again, never two");
            hosted.answer(seat, StepOutcome::Uncertain { steps: 1 }).await;
            assert!(matches!(hosted.kept.0.lock().last(), Some(Learning::Release { .. })), "uncertain: the seat is let go");
            assert_eq!(hosted.ram_free(), 424, "its walk is not proven ended: the host memory stays leased");
            hosted.state.on_said(&hosted.port, Said::Seat { seat, state: SeatState::Released }).await;
            assert_eq!(hosted.ram_free(), 1024, "released: it goes with the seat's other guards");
        }

        // what this catches (Codex and Cormac on 76685f0f0d): a lesson whose host need no lesson's release would
        // cover (Kimi's 14.93 GB at one row against a 13.88 GB ceiling on the 5090) waiting seated for good with its
        // device memory held, or told unreserved into an allocation that fails. Its seat is let go, no lesson is
        // told, and the bucket's ask stands: its Released seats nothing while nothing changed, and the memory coming
        // free seats it again.
        #[tokio::test]
        async fn a_lesson_no_lessons_release_would_cover_lets_its_seat_go_and_its_ask_seats_it_again() {
            let hosted = Hosted::new().await;
            let occupied = crate::inference::training_admission::try_training_memory(&hosted.state.authority.resources, Admission::Free(&hosted.state.authority.serving), "occupier", ResourceKind::Ram, mib(600))
                .expect("test: the authority answers")
                .expect("test: 600 MiB of the 1 GiB is granted");
            let seat = hosted.seat(0, mib(600)).await;
            assert!(matches!(hosted.kept.0.lock().last(), Some(Learning::Release { .. })), "not told and not left seated: the seat is let go");
            assert!(hosted.state.on_engine.waits_for_memory(), "its ask stands");
            hosted.state.on_said(&hosted.port, Said::Seat { seat, state: SeatState::Released }).await;
            let told = hosted.kept.told();
            hosted.state.on_free(&hosted.port, "qwen").await;
            assert_eq!(hosted.kept.told(), told, "nothing was freed: nothing is measured again");
            drop(occupied);
            hosted.state.on_free(&hosted.port, "qwen").await;
            assert_eq!(hosted.kept.told(), told + 1, "the memory came free: the bucket seats again");
            hosted.kept.measured();
        }

        // what this catches: a stop, or a second one, while a lesson is in flight leaving its host memory leased
        // after the lesson was cancelled, or letting it go before the engine answered.
        #[tokio::test]
        async fn a_lesson_cancelled_by_a_stop_lets_go_when_the_engine_answers_and_a_second_stop_finds_nothing() {
            let hosted = Hosted::new().await;
            let seat = hosted.seat(0, mib(600)).await;
            hosted.state.stop_admitting().await;
            assert_eq!(hosted.ram_free(), 424, "stopping: the lesson in flight keeps what it walks under");
            hosted.answer(seat, StepOutcome::Refused { why: "her lesson was cancelled".into() }).await;
            assert_eq!(hosted.ram_free(), 1024, "the engine said it ended: let go");
            hosted.state.stop_admitting().await;
            hosted.state.let_go_seats();
            hosted.state.on_said(&hosted.port, Said::Seat { seat, state: SeatState::Released }).await;
            assert_eq!(hosted.ram_free(), 1024);
            assert!(!hosted.state.seated_on_engine(&hosted.keys[0]));
        }
    }

    // what this catches (the 5090, 2026-12-08 03:04-03:19Z: all ten completions Sahar's, Kimi's reviewed
    // correction pending with learned=0): a seated bucket kept the device until its whole bucket drained
    // while another bucket waited on an ask nothing yielded to. And (Cormac on b670dcf1d8) a yield after
    // one lesson whatever seating cost, so two deep buckets would pay a whole seating per lesson. Sahar
    // learns on while her learning since seated is under what seating her cost; past it, she saves and lets
    // go, her Released grants Kimi's ask, and her last lesson stays pending. The time her
    // stream took to be bound back is said and is not learning, and no clock of the trainer's is read (the M5, 2026-12-25
    // 21:20Z: a walk open 1,232 s that worked 227 s held every other seat's Load that long).
    #[tokio::test]
    async fn a_seat_past_its_measured_tenure_yields_to_a_waiting_ask_it_covers() {
        let ten = std::time::Duration::from_secs(10);
        // a save as dear as nine seconds: paid by each lesson, so it never lengthens her tenure (Codex on #6598)
        let nine = std::time::Duration::from_secs(9);
        let c = sahar_seated_kimi_waiting(ten, 600 << 20, None).await;
        c.learned(std::time::Duration::from_secs(4)).await;
        c.saved(nine, 1).await;
        assert_eq!(c.last(), "learn", "4 s learned of a 10 s seating: she keeps the device");
        c.learned(std::time::Duration::from_secs(7)).await;
        c.saved(nine, 2).await;
        assert_eq!(c.last(), "release", "11 s learned covers her 10 s seating and Kimi waits: saved, her seat lets go");
        let port: Arc<dyn LearnPort> = c.kept.clone();
        assert_eq!(c.state.bucket_example_count(c.sahar.persona_id, "geography", "qwen").await, Some(1), "her third lesson stays pending for her next seating");
        c.state.on_said(&port, Said::Seat { seat: c.seat, state: SeatState::Released }).await;
        c.state.on_free(&port, "qwen").await;
        assert!(c.state.seated_on_engine(&c.kimi), "her release granted Kimi's ask: Kimi is measured on it");
        assert_eq!(c.last(), "measure");
    }

    // what this catches (Cormac on b670dcf1d8): a yield to an ask the release cannot cover frees the device
    // for no one. With 300 MiB held by another taker, Sahar's 501 MiB plus the 223 MiB free cannot cover
    // Kimi's 800 MiB: she learns on past her tenure.
    #[tokio::test]
    async fn a_seat_does_not_yield_to_an_ask_its_release_cannot_cover() {
        let ten = std::time::Duration::from_secs(10);
        let c = sahar_seated_kimi_waiting(ten, 800 << 20, Some(300 << 20)).await;
        c.learned(std::time::Duration::from_secs(20)).await;
        c.saved(std::time::Duration::from_secs(1), 1).await;
        assert_eq!(c.last(), "learn", "her release cannot cover Kimi's ask: she learns her next lesson");
    }

    // what this catches (card 764701f0): a bucket's whole-seat ask granted after its rows were
    // retired. The grant is taken into its reserve and the bucket is seated again, finds nothing to
    // learn and seats nothing, and the reserve stayed pinned with no seat to spend it. Now it goes back.
    #[tokio::test]
    async fn a_reserve_granted_to_a_bucket_with_nothing_to_learn_goes_back() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let free_vram = |state: &Arc<TrainingTriggerState>| state.authority.resources.board().kinds.iter().find(|k| k.kind == crate::resources::ResourceKind::Vram).map(|k| k.available_bytes);
        let occupied = occupy(&state);
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        refused(&state, &key, &kept, 512 << 20).await;
        let submissions: Vec<Uuid> = state.counts_of(&key).await.expect("test: her rows read").iter().map(|row| row.id).collect();
        state
            .retire(crate::modules::training_trigger::RetireSelection::Submissions(submissions), "test: withdrawn while she waits".into(), None)
            .await
            .expect("test: her pending rows retire");
        drop(occupied); // the release grants her whole-seat ask
        let told = kept.told();
        state.on_free(&port, "qwen").await;
        assert_eq!(kept.told(), told, "nothing left to learn: nothing is measured");
        assert!(!state.seated_on_engine(&key));
        assert_eq!(free_vram(&state), Some(1 << 30), "the granted reserve went back: the whole 1 GiB is free");
    }

    // what this catches (card 347f2b07, read on #6574 fdbd0f2e71): a bucket granted its whole-seat ask and seated again
    // for a mind with no turn on this Core yet. Her Measure waits on her, and the grant stayed pinned in her reserve,
    // used by nobody, for as long as she rested. It goes back when the engine says she is waited for; the seat stays,
    // and her Measured leases as a first seating does.
    #[tokio::test]
    async fn a_seat_that_awaits_her_first_turn_holds_no_reserve() {
        let (state, key, _home, _dir, _guard) = waiting().await;
        let free_vram = |state: &Arc<TrainingTriggerState>| state.authority.resources.board().kinds.iter().find(|k| k.kind == crate::resources::ResourceKind::Vram).map(|k| k.available_bytes);
        let occupied = occupy(&state);
        let kept = Arc::new(Kept::default());
        let port: Arc<dyn LearnPort> = kept.clone();
        refused(&state, &key, &kept, 512 << 20).await;
        drop(occupied); // the release grants her whole-seat ask
        state.on_free(&port, "qwen").await;
        let seat = kept.measured();
        assert_eq!(free_vram(&state), Some(512 << 20), "seated again on her grant: 512 MiB is reserved for her");

        state.on_said(&port, Said::Seat { seat, state: SeatState::AwaitsHerTurn }).await;
        assert_eq!(free_vram(&state), Some(1 << 30), "she has not turned here: nothing is held for her");
        assert!(state.seated_on_engine(&key), "the seat stays, waiting on her");
        assert_eq!(kept.measured(), seat, "nothing more is told until she turns");

        let weights = vec![MemoryRow { device: "CUDA0".into(), buffer_type: "CUDA0".into(), role: MemoryRole::Weights, bytes: 512 << 20, host: false }];
        state.on_said(&port, Said::Seat { seat, state: SeatState::Measured { weights } }).await;
        assert!(matches!(kept.0.lock().last(), Some(Learning::Load { .. })), "her first turn measured her: her weights are leased and loaded");
        assert_eq!(free_vram(&state), Some(512 << 20), "leased as a first seating leases");
    }
}
