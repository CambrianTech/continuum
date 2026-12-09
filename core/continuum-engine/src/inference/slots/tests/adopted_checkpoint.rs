use super::*;
use axum::{extract::Path, http::StatusCode, routing::post, Json, Router};
use std::sync::atomic::{AtomicUsize, Ordering};

// Regression: core adoption has no Child/generation, but its physical residents
// must still be saved. A failed save must not authorize retirement or fake warmth.
#[tokio::test]
async fn adopted_checkpoint_uses_its_ledger_and_classifies_save_completion(
) -> Result<(), Box<dyn std::error::Error>> {
    for behavior in 0..4 {
        let calls = Arc::new(AtomicUsize::new(0));
        let save_started = Arc::new(tokio::sync::Notify::new());
        let app = Router::new().route("/props", axum::routing::get(|| async {
            Json(serde_json::json!({"total_slots": 3}))
        })).route("/slots/{slot}", post({
            let save_started = save_started.clone();
            let calls = calls.clone();
            move |Path(slot): Path<u32>, Json(body): Json<serde_json::Value>| {
                let save_started = save_started.clone();
                let calls = calls.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    if behavior == 3 {
                        save_started.notify_one();
                        std::future::pending::<()>().await;
                    }
                    match behavior {
                        1 => (StatusCode::BAD_REQUEST, Json(serde_json::json!({
                            "error": {"code": 400, "type": "invalid_request_error", "message": "save refused"}
                        }))),
                        2 => (StatusCode::OK, Json(serde_json::json!({"unverified": true}))),
                        _ => (StatusCode::OK, Json(serde_json::json!({
                            "id_slot": slot, "filename": body["filename"], "n_saved": 10
                        }))),
                    }
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let root = format!("http://{address}");
        let server = tokio::spawn(async move { axum::serve(listener, app).await });
        let pool = directory().ensure_pool(&root, 3);
        let endpoint = directory().endpoint(&root);
        let process = crate::inference::engine_residency::EngineIncarnation::of(
            std::process::id(),
            address.port(),
        )
        .ok_or("fixture process identity unavailable")?;
        let pages = tempfile::tempdir()?;
        assert_eq!(
            adopt_engine_ledger(&pool, pages.path(), process.pid, process.started_s),
            Err(AdoptRefusal::NoLedger),
            "fresh adoption installs an empty stamped ledger, with no prior pages",
        );
        let key = PageKey::mind(Uuid::new_v4()).ok_or("fixture mind key unavailable")?;
        pool.plan_paging(0, key);
        let mut transition = endpoint.transition().await;
        let client = reqwest::Client::new();
        let mut wrong_process = process;
        wrong_process.started_s += 1;
        assert!(transition
            .checkpoint_adopted_before_replacement(
                &client,
                &root,
                AdoptedCheckpoint {
                    incarnation: wrong_process,
                    intent: AdoptedCheckpointIntent::Replace
                },
                &|| true,
            )
            .await
            .is_err());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "wrong ledger identity sends no save"
        );
        let saved = if behavior == 3 {
            {
                let save = transition.checkpoint_adopted_before_replacement(
                    &client,
                    &root,
                    AdoptedCheckpoint {
                        incarnation: process,
                        intent: AdoptedCheckpointIntent::Replace,
                    },
                    &|| true,
                );
                tokio::pin!(save);
                tokio::select! {
                    result = &mut save => return Err(format!("pending save unexpectedly completed: {result:?}").into()),
                    () = save_started.notified() => {},
                    () = tokio::time::sleep(std::time::Duration::from_secs(5)) => return Err("save request never reached fixture".into()),
                }
                // Drop the pending HTTP save while its physical completion is unknown.
            }
            false
        } else {
            transition
                .checkpoint_adopted_before_replacement(
                    &client,
                    &root,
                    AdoptedCheckpoint {
                        incarnation: process,
                        intent: AdoptedCheckpointIntent::Replace,
                    },
                    &|| true,
                )
                .await
                .is_ok()
        };
        assert_eq!(saved, behavior == 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(
            endpoint.is_ready(),
            behavior == 1,
            "only terminal refusal resumes"
        );
        assert_eq!(endpoint.paging_recovery_required(), behavior >= 2);
        assert!(
            transition.previous_generation().is_none(),
            "adoption invents no Child ownership"
        );
        pool.take_resident(0);
        assert_eq!(pool.plan_paging(0, key).restore, behavior == 0);
        drop(transition);
        server.abort();
    }
    Ok(())
}

// what this catches (card 931cfd22; Codex on #5413): a replacement refused before its adopted
// incumbent was signalled leaving the endpoint closed, so a resident could not be admitted to
// an engine that still runs (enrico 2026-10-25). The writer hands back what it found: an open
// endpoint refused with no known pool reopens and admits a turn; one already closed when the
// writer took it stays closed.
#[tokio::test]
async fn a_refused_adopted_replacement_hands_the_endpoint_back_as_found(
) -> Result<(), Box<dyn std::error::Error>> {
    let root = format!("test://refused-handback-{}", Uuid::new_v4());
    let endpoint = directory().endpoint(&root);
    assert!(
        endpoint.is_ready(),
        "an adopted engine's endpoint starts open"
    );
    // The launch path's conditional writer, which reads what it takes over under the guard.
    let mut transition = endpoint
        .transition_if(&|| true)
        .await
        .map_err(|()| "transition refused")?;
    assert!(!endpoint.is_ready(), "the replacement's writer closed it");
    let process = crate::inference::engine_residency::EngineIncarnation::of(std::process::id(), 1)
        .ok_or("fixture process identity unavailable")?;
    let refused = transition
        .checkpoint_adopted_before_replacement(
            &reqwest::Client::new(),
            &root,
            AdoptedCheckpoint {
                incarnation: process,
                intent: AdoptedCheckpointIntent::Replace,
            },
            &|| true,
        )
        .await;
    // Unprobed, it discovers first; nothing answers this root, so the miss is the refusal's source.
    assert!(
        matches!(
            refused,
            Err(AdoptedCheckpointRefusal::UnknownPool(
                PoolDiscoveryMiss::Transport { .. }
            ))
        ),
        "an adopted endpoint whose discovery finds no pool refuses as UnknownPool: {refused:?}"
    );
    assert!(
        transition.hand_back_unchanged(),
        "nothing changed: handed back open"
    );
    drop(transition);
    assert!(endpoint.is_ready());
    assert!(
        endpoint.admit().await.is_ok(),
        "a resident's turn is admitted again"
    );

    // From an OPEN endpoint, the unconditional writer still never hands back: it closed
    // readiness before it held the guard, so it does not know what it took over.
    let unconditional = endpoint.transition().await;
    assert!(
        !unconditional.hand_back_unchanged(),
        "the unconditional writer never hands back"
    );
    drop(unconditional); // and leaves the endpoint closed
    assert!(!endpoint.is_ready());
    let found_closed = endpoint
        .transition_if(&|| true)
        .await
        .map_err(|()| "transition refused")?;
    assert!(
        !found_closed.hand_back_unchanged(),
        "closed when found stays closed"
    );
    drop(found_closed);
    assert!(!endpoint.is_ready());
    Ok(())
}

// what this catches: the serving owner asking to replace an adopted engine before its pool can
// be checkpointed (refused and handed back, and never asked again: the M5 2026-11-03 04:22Z
// stayed on fixed slots), or treating a pool with no verified ledger as ready.
#[test]
fn an_adopted_replacement_is_ready_only_once_its_pool_and_ledger_are_known(
) -> Result<(), Box<dyn std::error::Error>> {
    let root = format!("test://adopted-ready-{}", Uuid::new_v4());
    assert!(
        !directory().adopted_replacement_ready(&root),
        "no pool known yet"
    );
    let pool = directory().ensure_pool(&root, 3);
    assert!(
        !directory().adopted_replacement_ready(&root),
        "a pool without a verified ledger"
    );
    let process = crate::inference::engine_residency::EngineIncarnation::of(std::process::id(), 1)
        .ok_or("fixture process identity unavailable")?;
    let pages = tempfile::tempdir()?;
    // A fresh adoption has no prior pages, and installs an empty ledger stamped with the engine.
    let _ = adopt_engine_ledger(&pool, pages.path(), process.pid, process.started_s);
    assert!(
        directory().adopted_replacement_ready(&root),
        "pool and ledger known: a checkpoint can run"
    );
    Ok(())
}

// what this catches: the M5 2026-11-04 14:56Z regression. After a core-only restart the core
// adopted the running engine; pool growth asked to replace it 5 s later, before any request had
// probed /props, and the checkpoint refused "adopted checkpoint requires a known pool", spending
// the run's one growth relaunch (every window stayed ~24k). An Unprobed adopted endpoint now
// discovers its pool before the checkpoint; only a real miss refuses, carrying its typed cause.
#[tokio::test]
async fn an_unprobed_adopted_endpoint_discovers_its_pool_before_the_checkpoint(
) -> Result<(), Box<dyn std::error::Error>> {
    let props_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let props_calls = Arc::new(AtomicUsize::new(0));
    let saves = Arc::new(AtomicUsize::new(0));
    let app = Router::new().route("/props", axum::routing::get({
        let props_ready = props_ready.clone();
        let props_calls = props_calls.clone();
        move || {
            props_calls.fetch_add(1, Ordering::SeqCst);
            let ready = props_ready.load(Ordering::SeqCst);
            async move {
                if ready {
                    (StatusCode::OK, Json(serde_json::json!({"total_slots": 3})))
                } else {
                    (StatusCode::SERVICE_UNAVAILABLE, Json(serde_json::json!({"error": "loading"})))
                }
            }
        }
    })).route("/slots/{slot}", post({
        let saves = saves.clone();
        move |Path(slot): Path<u32>, Json(body): Json<serde_json::Value>| {
            saves.fetch_add(1, Ordering::SeqCst);
            async move {
                Json(serde_json::json!({"id_slot": slot, "filename": body["filename"], "n_saved": 10}))
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let root = format!("http://{address}");
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::new();
    let process = crate::inference::engine_residency::EngineIncarnation::of(
        std::process::id(),
        address.port(),
    )
    .ok_or("fixture process identity unavailable")?;
    assert!(
        matches!(directory().get(&root), Probed::NotAsked),
        "adopted and never probed"
    );

    // A loading engine is a real unknown: the refusal names it, and nothing latches.
    let loading = directory()
        .adopted_checkpoint_pool(&client, &root, process)
        .await;
    assert!(
        matches!(
            loading,
            Err(AdoptedCheckpointRefusal::UnknownPool(
                PoolDiscoveryMiss::NotReady { status: 503 }
            ))
        ),
        "{:?}",
        loading.as_ref().err()
    );
    assert!(
        matches!(directory().get(&root), Probed::NotAsked),
        "a transient props status never latches"
    );

    // Answering props, the pre-flight discovers the pool instead of refusing UnknownPool. The live
    // lane record is not this fixture, so no ledger is adopted: the next refusal is the ledger's.
    props_ready.store(true, Ordering::SeqCst);
    let discovered = directory()
        .adopted_checkpoint_pool(&client, &root, process)
        .await;
    assert!(
        matches!(discovered, Err(AdoptedCheckpointRefusal::UnverifiedLedger)),
        "{:?}",
        discovered.as_ref().err()
    );
    let Probed::Known(pool) = directory().get(&root) else {
        return Err("discovery installed no pool".into());
    };
    assert_eq!(pool.n_slots(), 3, "the pool props reports");
    assert_eq!(props_calls.load(Ordering::SeqCst), 2);

    // With the engine's ledger, the checkpoint under the replacement's writer saves its resident.
    let pages = tempfile::tempdir()?;
    let _ = adopt_engine_ledger(&pool, pages.path(), process.pid, process.started_s);
    let key = PageKey::mind(Uuid::new_v4()).ok_or("fixture mind key unavailable")?;
    pool.plan_paging(0, key);
    let mut transition = directory().endpoint(&root).transition().await;
    transition
        .checkpoint_adopted_before_replacement(
            &client,
            &root,
            AdoptedCheckpoint {
                incarnation: process,
                intent: AdoptedCheckpointIntent::Replace,
            },
            &|| true,
        )
        .await?;
    assert_eq!(
        saves.load(Ordering::SeqCst),
        1,
        "the resident was saved before the replacement"
    );
    assert_eq!(
        props_calls.load(Ordering::SeqCst),
        2,
        "a discovered pool is not probed again"
    );
    drop(transition);
    server.abort();
    Ok(())
}

// what this catches (CONTINUUM-ENGINE 4.9, I1; Codex on #6041/#6042): a stop that reopened its
// adopted endpoint after a refused save, as a replacement does. A typed refusal (the engine's
// request-error envelope) left the engine untouched: a replacement hands it back to serving, a stop
// stays suspended because the node is stopping. A malformed reply proves nothing about what the
// engine did, so both stay closed (quarantined custody), and the stop reports the KV as held.
#[tokio::test]
async fn a_refused_save_reopens_a_replacement_but_never_a_stop(
) -> Result<(), Box<dyn std::error::Error>> {
    let typed = serde_json::json!({"error": {"code": 400, "type": "invalid_request_error", "message": "slot save refused"}});
    let malformed = serde_json::json!({"error": "refused"});
    for (reply, typed_refusal) in [(typed, true), (malformed, false)] {
        for intent in [
            AdoptedCheckpointIntent::Replace,
            AdoptedCheckpointIntent::Stop,
        ] {
            let reply = reply.clone();
            let app = Router::new()
                .route(
                    "/props",
                    axum::routing::get(|| async { Json(serde_json::json!({"total_slots": 2})) }),
                )
                .route(
                    "/slots/{slot}",
                    post(move || {
                        let reply = reply.clone();
                        async move { (StatusCode::BAD_REQUEST, Json(reply)) }
                    }),
                );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            let root = format!("http://{address}");
            let server = tokio::spawn(async move { axum::serve(listener, app).await });
            let client = reqwest::Client::new();
            let process = crate::inference::engine_residency::EngineIncarnation::of(
                std::process::id(),
                address.port(),
            )
            .ok_or("fixture process identity unavailable")?;
            let _discovered = directory()
                .adopted_checkpoint_pool(&client, &root, process)
                .await;
            let Probed::Known(pool) = directory().get(&root) else {
                panic!("discovery installed no pool at {root}")
            };
            let pages = tempfile::tempdir()?;
            // An empty page directory holds no ledger to carry: the pool is adopted fresh.
            let adopted = adopt_engine_ledger(&pool, pages.path(), process.pid, process.started_s);
            assert!(
                matches!(adopted, Ok(_) | Err(AdoptRefusal::NoLedger)),
                "fixture ledger: {adopted:?}"
            );
            pool.plan_paging(
                0,
                PageKey::mind(Uuid::new_v4()).ok_or("fixture mind key unavailable")?,
            );
            let endpoint = directory().endpoint(&root);
            let mut transition = endpoint.transition().await;
            let refused = transition
                .checkpoint_adopted_before_replacement(
                    &client,
                    &root,
                    AdoptedCheckpoint {
                        incarnation: process,
                        intent,
                    },
                    &|| true,
                )
                .await;
            assert!(
                matches!(refused, Err(AdoptedCheckpointRefusal::Save { .. })),
                "{intent:?}: the save itself refused, nothing earlier: {refused:?}"
            );
            match (typed_refusal, intent) {
                (true, AdoptedCheckpointIntent::Replace) => assert!(
                    endpoint.is_ready(),
                    "a typed refusal hands the untouched engine back to a replacement"
                ),
                (true, AdoptedCheckpointIntent::Stop) => assert!(
                    !endpoint.is_ready(),
                    "a stop stays suspended after a typed refusal"
                ),
                (false, _) => assert!(
                    !endpoint.is_ready(),
                    "{intent:?}: a malformed reply proves nothing, so custody stays closed"
                ),
            }
            drop(transition);
            server.abort();
        }
    }
    Ok(())
}

// what this catches (CONTINUUM-ENGINE 4.9.5, I1; the M5 2026-11-15 16:48:43Z
// `stop_checkpoint_skipped reason=Adopted`): a stop over an engine this core adopted saving none of
// its residents. With the Stop intent the adopted checkpoint saves every resident a slot holds, and
// the endpoint stays suspended afterwards: the node is stopping.
#[tokio::test]
async fn a_stop_saves_every_resident_of_an_adopted_engine_and_stays_suspended(
) -> Result<(), Box<dyn std::error::Error>> {
    // Each save the engine received: the slot and the page file it was asked to write.
    let saves = Arc::new(parking_lot::Mutex::new(Vec::<(u32, String)>::new()));
    let app = Router::new()
        .route("/props", axum::routing::get(|| async { Json(serde_json::json!({"total_slots": 2})) }))
        .route("/slots/{slot}", post({
            let saves = saves.clone();
            move |Path(slot): Path<u32>, Json(body): Json<serde_json::Value>| {
                let filename = body["filename"].as_str().map(str::to_owned);
                if let Some(file) = &filename {
                    saves.lock().push((slot, file.clone()));
                }
                async move { Json(serde_json::json!({"id_slot": slot, "filename": filename, "n_saved": 10})) }
            }
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let root = format!("http://{address}");
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let client = reqwest::Client::new();
    let process = crate::inference::engine_residency::EngineIncarnation::of(
        std::process::id(),
        address.port(),
    )
    .ok_or("fixture process identity unavailable")?;
    let _discovered = directory()
        .adopted_checkpoint_pool(&client, &root, process)
        .await;
    let Probed::Known(pool) = directory().get(&root) else {
        panic!("discovery installed no pool at {root}")
    };
    let pages = tempfile::tempdir()?;
    let adopted = adopt_engine_ledger(&pool, pages.path(), process.pid, process.started_s);
    assert!(
        matches!(adopted, Ok(_) | Err(AdoptRefusal::NoLedger)),
        "fixture ledger: {adopted:?}"
    );
    let first = PageKey::mind(Uuid::new_v4()).ok_or("fixture mind key unavailable")?;
    let second = PageKey::mind(Uuid::new_v4()).ok_or("fixture mind key unavailable")?;
    pool.plan_paging(0, first);
    pool.plan_paging(1, second);
    let endpoint = directory().endpoint(&root);
    let mut transition = endpoint.transition().await;
    let saved = transition
        .checkpoint_adopted_before_replacement(
            &client,
            &root,
            AdoptedCheckpoint {
                incarnation: process,
                intent: AdoptedCheckpointIntent::Stop,
            },
            &|| true,
        )
        .await;
    assert!(saved.is_ok(), "every resident saved: {saved:?}");
    let mut received = saves.lock().clone();
    received.sort();
    assert_eq!(
        received.iter().map(|(slot, _)| *slot).collect::<Vec<_>>(),
        vec![0, 1],
        "each resident's own slot was saved once: {received:?}"
    );
    assert_ne!(
        received[0].1, received[1].1,
        "each resident to her own page file: {received:?}"
    );
    drop(transition);
    assert!(
        !endpoint.is_ready(),
        "the stopping node's endpoint stays suspended after the checkpoint's writer is gone"
    );
    server.abort();
    Ok(())
}
