use super::*;
use crate::inference::learning::{Learning, Unavailable};

/// Every command the trainer told, in order.
#[derive(Default)]
struct Told(parking_lot::Mutex<Vec<Learning>>);

impl LearnPort for Told {
    fn tell(&self, learning: Learning) -> Result<(), Unavailable> {
        self.0.lock().push(learning);
        Ok(())
    }
}

// what this catches (the M5, 2026-11-30: zero learning.* probes in three hours): a resident with no
// credit staged never seated, so her prefill never learned. She is seated as her continuous self gene
// with no lesson, and a second swap-in tells the engine nothing more.
#[tokio::test]
async fn a_resident_with_no_credit_is_seated_once_as_her_continuous_gene() {
    let home = tempfile::tempdir().expect("test: home"); // test fixture: a temp dir this test owns
    let _guard = crate::paths::test_home::HomeGuard::set(home.path()).await;
    let (trigger, _executor, _dir) = crate::commands::training_trigger::test_support::build_runtime_trigger_only().await;
    let state = trigger.state.clone();
    let told = Arc::new(Told::default());
    let port: Arc<dyn LearnPort> = told.clone();
    let key = continuous_key(Uuid::new_v4(), "qwen");

    state.seat_resident_on(&port, &key).await.expect("test: she is seated"); // test: the port is the test's own recorder
    state.seat_resident_on(&port, &key).await.expect("test: a second swap-in is a no-op"); // test: the same recorder, the same key

    let told = told.0.lock();
    assert_eq!(told.len(), 1, "one seat for her, however many times she swaps in");
    match &told[0] {
        Learning::Measure(measure) => {
            assert!(matches!(measure.sizing, Sizing::Continuous), "her continuous seat carries no lesson");
            assert_eq!(measure.mind, PersonaId(key.persona_id));
            match &measure.shadow {
                ShadowSource::Fresh(fresh) => assert_eq!(fresh.top_layers, CONTINUOUS_TOP_LAYERS, "her continuous shadow adapts the measured cheap geometry"),
                ShadowSource::Generation(_) => panic!("test: a resident with no generation starts fresh"),
            }
        }
        _ => panic!("test: the one command is a Measure"),
    }
    assert!(state.seated_on_engine(&key), "she is held as seated while the engine measures");
}

// what this catches (Codex on #6334, 2026-12-02): her continuous seat learns only from her prefill, so no credit
// carries its progress. A stop after steps her prefill committed, with zero credit steps, must save a generation
// (none was saved before 1fb278d83) and record its steps with no positions; the reopened core seats her from that
// generation, whose directory holds her optimizer block, and treats nothing as unsaved until a new step commits.
#[tokio::test]
async fn her_prefill_steps_survive_a_stop_and_she_reopens_from_their_generation() {
    use crate::inference::learning::{GenerationOutcome, MemoryRole, MemoryRow, OptimizerStart, SeatState};
    use continuum_mind::runtime::ServiceModule;
    use std::num::NonZeroU32;
    let home = tempfile::tempdir().expect("test: home"); // test fixture: a temp dir this test owns
    let _guard = crate::paths::test_home::HomeGuard::set(home.path()).await;
    continuum_kernel::system_resources::disk_reporters::prepare_writer_fixture().await; // the engine-train class, as boot registers it
    let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
    let (trigger, _executor) = crate::commands::training_trigger::test_support::build_runtime(Arc::clone(&adapter)).await;
    let told = Arc::new(Told::default());
    let port: Arc<dyn LearnPort> = told.clone();
    let key = continuous_key(Uuid::new_v4(), "qwen");
    let rows = |role| vec![MemoryRow { device: "MTL0".into(), buffer_type: "MTL0".into(), role, bytes: 1 << 20, host: false }];
    let last = |told: &Told| told.0.lock().last().map(|learning| match learning {
        Learning::Measure(_) => "measure",
        Learning::Load { .. } => "load",
        Learning::Seat(_) => "seat",
        Learning::Learn(_) => "learn",
        Learning::Checkpoint { .. } => "checkpoint",
        Learning::Release { .. } => "release",
    });

    let state = trigger.state.clone();
    state.seat_resident_on(&port, &key).await.expect("test: she is seated"); // test: the port is the test's own recorder
    let seat = match told.0.lock().first() {
        Some(Learning::Measure(measure)) => measure.seat,
        _ => panic!("test: the first command is her Measure"),
    };
    let say = |state_| Said::Seat { seat, state: state_ };
    state.on_said(&port, say(SeatState::Measured { weights: rows(MemoryRole::Weights) })).await;
    let lesson_rows = NonZeroU32::MIN;
    state.on_said(&port, say(SeatState::Loaded { optimizer: rows(MemoryRole::OptimizerStatic), workspace: rows(MemoryRole::SharedComputeRequired), reply_rows: lesson_rows, lesson_rows })).await;
    state.on_said(&port, say(SeatState::Seated { optimizer: OptimizerStart::Cold })).await;
    assert_eq!(last(&told), Some("seat"), "seated with no credit: nothing more is told");

    // she serves; her prefill commits three steps, and the core stops
    state.on_said(&port, Said::Committed { seat, steps: 3 }).await;
    assert_eq!(state.checkpoint_seats_on(port.as_ref()).expect("test: the stop's checkpoint is told"), 1, "her prefill's steps are progress to save"); // test: the recorder takes every command
    let into = match told.0.lock().last() {
        Some(Learning::Checkpoint { into, .. }) => into.clone(),
        _ => panic!("test: the stop told a checkpoint"),
    };
    let saved_into = into.clone();
    state.on_said(&port, Said::Generation { seat, outcome: GenerationOutcome::Saved { into: saved_into, steps: 3 } }).await;
    let generation = state.durable.require().expect("test: the journal is open").checkpoint_of(&key).await.expect("test: the journal reads").expect("test: her generation is recorded"); // test: this trigger's own store
    assert_eq!(generation.steps, 3, "the generation holds the steps her prefill committed");
    assert!(generation.positions.is_empty(), "and no credit's positions");
    trigger.shutdown().await.expect("test: the core stops"); // test: nothing else holds the trigger

    // the core starts again over the same journal
    let (reopened, _executor) = crate::commands::training_trigger::test_support::build_runtime(adapter).await;
    let state = reopened.state.clone();
    let told = Arc::new(Told::default());
    let port: Arc<dyn LearnPort> = told.clone();
    state.seat_resident_on(&port, &key).await.expect("test: she is seated again"); // test: the port is the test's own recorder
    let seat = match told.0.lock().first() {
        Some(Learning::Measure(measure)) => {
            match &measure.shadow {
                // the driver restores her optimizer block from this directory (`optimizer.block`), its steps with it
                ShadowSource::Generation(dir) => assert_eq!(dir, &into, "she reopens from the generation her stop saved"),
                ShadowSource::Fresh(_) => panic!("test: a resident with a saved generation never starts fresh"),
            }
            measure.seat
        }
        _ => panic!("test: the first command is her Measure"),
    };
    let unsaved = |state: &TrainingTriggerState| state.on_engine.seats.lock().get(&seat).map(|held| held.run.unsaved_steps());
    assert_eq!(unsaved(&state), Some(false), "reopened, nothing is unsaved until a new step commits");
    // the restored block resumes her count past the generation's (ggml-opt `iter = *block.steps + 1`)
    state.on_said(&port, Said::Committed { seat, steps: 4 }).await;
    assert_eq!(unsaved(&state), Some(true), "a step past her generation is progress to save");
}
