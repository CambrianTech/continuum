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
