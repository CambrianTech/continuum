#![cfg(test)]
    use super::*;
    use crate::cognition::admission_clock;

    // what this catches: a relaunch's cost inferred from timestamps (Codex on the 2026-11-02 06:26Z
    // M5 re-home): whatever ends a step reads the act it is from the step's own scope, so the
    // condemned and dropped probes name it; outside a step there is no act, never a guessed one.
    #[tokio::test]
    async fn a_step_knows_which_act_it_is_and_nothing_outside_does() {
        let act = admission_clock::ActAt { persona: uuid::Uuid::from_u128(7), turn: uuid::Uuid::from_u128(8), step: 3 };
        let seen = super::until_step_ends(Some(act), async { admission_clock::current_act() }).await.expect("the step completes");
        assert_eq!(seen, Some(act), "inside the step, its act");
        assert_eq!(admission_clock::current_act(), None, "outside any step, no act");
    }

    // what this catches (Joel, 2026-12-13; the M5 the same day): a clock ending a step whose generation is still
    // running. Residents' 1M-token prefills were dropped at the 1,500 s act deadline and prefilled again. A step
    // that takes a whole day still ends with its own answer.
    #[tokio::test(start_paused = true)]
    async fn no_clock_ends_a_step() {
        let start = tokio::time::Instant::now();
        let day = std::time::Duration::from_secs(86_400);
        let ended = super::until_step_ends_or(None, async { tokio::time::sleep(day).await; 7 }, std::future::pending::<()>()).await;
        assert_eq!(ended, Ok(7), "the step's own answer, however long it took");
        assert_eq!(start.elapsed(), day);
    }

    // what this catches (card 4d2a64a2; Codex on #5700; card 5e79e1c1): an act on a condemned engine holding the
    // relaunch's drain, or ending without naming what it dropped. Condemned, the act ends at that instant, says its
    // generation was dispatched, names the innermost stage it was in, and the drop witness inside it, torn down with
    // the step, still reads the step it belonged to.
    #[tokio::test(start_paused = true)]
    async fn a_condemned_engine_ends_the_act_at_once_and_names_what_it_dropped() {
        use crate::cognition::admission_clock::stage;
        struct Witness(std::sync::Arc<std::sync::Mutex<Option<Option<admission_clock::ActAt>>>>);
        impl Drop for Witness {
            fn drop(&mut self) {
                *self.0.lock().expect("lock") = Some(admission_clock::current_act()); // test: a fixture step that must succeed
            }
        }
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let act = admission_clock::ActAt { persona: uuid::Uuid::from_u128(9), turn: uuid::Uuid::from_u128(10), step: 4 };
        let witness = Witness(std::sync::Arc::clone(&seen));
        let start = tokio::time::Instant::now();
        let condemned = async { tokio::time::sleep(std::time::Duration::from_secs(120)).await };
        let ended = super::until_step_ends_or(Some(act), stage("outer", async move {
            let _witness = witness;
            let _armed = crate::cognition::generation_drop::InFlight::arm("Eitan", crate::ai::RequestId::mint(), None, None);
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            stage("inner", std::future::pending::<()>()).await
        }), condemned)
        .await;
        let abandoned = ended.expect_err("test: the condemnation ends the step");
        assert!(abandoned.dispatched, "its generation was in flight");
        assert_eq!(abandoned.stage, Some(("inner", std::time::Duration::from_secs(100))), "the innermost await, timed from its entry");
        assert_eq!(start.elapsed(), std::time::Duration::from_secs(120), "at the condemnation");
        assert_eq!(*seen.lock().expect("lock"), Some(Some(act)), "the dropped generation named its step");
    }

    // what this catches: a turn iteration that never reached the model being counted as
    // an act. M5, 2026-09-20 ~21:55Z, build 0047d521b, 4 residents on 2 lanes at 67,072:
    // two `persona.act.pace` rows read `model_ms=0` with `residue_ms` equal to the WHOLE
    // act — 365,000 and 1,500,001 — while `delib.gate.lane_wait` read
    // `lanes_available=0`. Those were waits. A regression that classified them as acts
    // is what made the hour line say "8 acts, 0 writes".
    #[test]
    fn an_iteration_that_never_reached_the_model_is_a_wait_not_an_act() {
        // The two measured starved rows: no model time, no generation dispatched.
        assert_eq!(classify_act(None, 0), ActClass::LaneStarved, "365,000 ms residue, no model time");
        assert_eq!(classify_act(Some(0), 0), ActClass::LaneStarved);
        // A real act: the model answered.
        assert_eq!(classify_act(Some(18_400), 1), ActClass::Act);
        // A FAULTED generation still pushed a receipt — it reached the lane, so it is an
        // act that failed, never a starve. Misreading it as a starve would hide the very
        // inference faults `settle.inference_failed` exists to surface.
        assert_eq!(classify_act(None, 1), ActClass::Act);
        assert!(can_defer_input(0, 0, 0, 0));
        assert!(!can_defer_input(1, 0, 0, 0), "a dispatched generation is not replayable input");
        assert!(!can_defer_input(0, 1, 1, 0), "completed actions survive without replay");
        assert!(!can_defer_input(0, 0, 0, 1), "a prior transient fault must not disappear when the next step starves");
    }

    // what this catches: a lane wait advancing the pace cadence it is then judged
    // against — the measurement that can only rise. The M5 hour's rows were act_secs
    // 164, 249, 365, 866, 920, 1411, 1500 with rolling_mean_secs 693–1018; the 365 and
    // 1500 rows were waits, and folding them in inflated the mean every act after them.
    #[test]
    fn a_starved_turn_leaves_the_pace_cadence_where_it_was() {
        let mut pace = PaceCadence::default();
        assert!(pace.record(164.0, ActClass::Act));
        assert!(pace.record(249.0, ActClass::Act));
        let before = (pace.samples(), pace.mean_secs());
        // The 6-minute wait and the 25-minute one: neither is a sample.
        assert!(!pace.record(365.0, ActClass::LaneStarved));
        assert!(!pace.record(1500.0, ActClass::LaneStarved));
        assert_eq!(
            (pace.samples(), pace.mean_secs()),
            before,
            "a wait advances neither the sample count nor the mean"
        );
        // A real act does advance it.
        assert!(pace.record(866.0, ActClass::Act));
        assert_eq!(pace.samples(), 3);
        assert!(
            (pace.mean_secs() - (164.0 + 249.0 + 866.0) / 3.0).abs() < 1e-9,
            "the mean stands on acts only: {}",
            pace.mean_secs()
        );
    }

    // what this catches: "slow" being called on fewer than four real acts, which is how
    // a turn whose first iterations were lane waits would have been judged slow against
    // a mean built out of waiting. Same rule as the original `acts >= 3`, written in the
    // cadence's own unit.
    #[test]
    fn slow_needs_four_act_samples_never_a_wait() {
        let mut pace = PaceCadence::default();
        for _ in 0..6 {
            pace.record(1500.0, ActClass::LaneStarved);
        }
        assert_eq!(pace.samples(), 0);
        assert!(!pace.is_slow(1500.0), "six waits are not four acts");
        for _ in 0..4 {
            pace.record(10.0, ActClass::Act);
        }
        assert!(pace.is_slow(60.0), "6x the turn's own mean, on four real samples");
        assert!(!pace.is_slow(15.0), "under 2x the mean is not slow");
    }
