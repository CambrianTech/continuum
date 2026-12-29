#![cfg(test)]
    use super::*;

    // what this catches: the lazy recall embedder is safe to CONSTRUCT at boot —
    // no GPU/gateway probe fires until the first `embed` — and reports a stable
    // "resolving" identity + dim 0 until then, so nothing on the boot path can
    // wedge the IPC socket bind (the concurrency-guide non-negotiable this exists
    // to honor). Resolution itself needs the model registry, exercised live.
    #[test]
    fn lazy_recall_embedder_is_boot_safe_before_resolution() {
        let e = LazyRecallEmbedder::new();
        assert_eq!(e.id(), "recall-embedder(resolving)");
        assert_eq!(e.dim(), 0);
        assert!(e.unrelated_null().is_none());
    }

    // what this catches: the in-process neural embedder actually PRODUCES semantic
    // vectors — runtime proof the resolve_recall_embedder neural path works end to
    // end (registry lookup → LlamaCppAdapter → backend.embed → cosine), not just
    // that it compiles. Similar text must rank above unrelated text; a lexical or
    // broken embedder fails this. Exercises the real production path:
    // local_embed_adapter() → try_neural_embedder().
    // #[ignore]: needs the Qwen3-Embedding-0.6B GGUF on disk; CI without it skips.
    // Run: cargo test -p continuum-core --features metal,accelerate,test-fixtures \
    //   --lib ai::embedding::tests::in_process_embedder_ranks_semantic_similarity \
    //   -- --ignored --nocapture
    #[tokio::test]
    #[ignore]
    async fn in_process_embedder_ranks_semantic_similarity() {
        // local_embed_adapter() reads the process-wide registry; seed it (idempotent
        // — ignore "already initialized" when run alongside other tests).
        let _ = crate::model_registry::init_global();

        let (adapter, model_id) =
            local_embed_adapter().expect("embed GGUF must be on disk for this real-model test");
        eprintln!("[embed-test] loaded in-process embed adapter: {model_id}");

        let embedder = try_neural_embedder(adapter, CANONICAL_EMBED_MODEL)
            .await
            .expect("neural embedder probe must succeed with a real embed model on disk");

        let anchor = embedder
            .embed("the deployment failed with a compile error")
            .await
            .expect("test: the real embedder embeds");
        let similar = embedder
            .embed("the build broke because the code did not compile")
            .await
            .expect("test: the real embedder embeds");
        let different = embedder
            .embed("she watered the tomato plants in the garden")
            .await
            .expect("test: the real embedder embeds");

        assert!(
            !anchor.is_empty(),
            "real embed must return a non-empty vector"
        );
        eprintln!(
            "[embed-test] dim={} (canonical={})",
            anchor.len(),
            CANONICAL_EMBED_DIM
        );

        let sim = cosine_similarity(&anchor, &similar);
        let dif = cosine_similarity(&anchor, &different);
        eprintln!("[embed-test] cosine(similar)={sim:.4}  cosine(different)={dif:.4}");

        assert!(
            sim > dif,
            "semantically similar text must rank above unrelated text: {sim} !> {dif}"
        );
        assert!(sim > 0.5, "similar pair should be clearly related: {sim}");
    }

    // what this catches: the rung-1 load-probe-fail storm (BigMama's Windows
    // node, 2026-08-02 — 102 llama_context creations × ~1200 MiB, zero IPC).
    // A failed shared resolve must consume exactly ONE attempt and every
    // subsequent resolve inside the cooldown must return fast WITHOUT
    // re-attempting a model load. Runs with no model registry installed, so
    // rung 1 fails at `local_embed_adapter` — the cheap flavor of the same
    // failure path the storm rode.
    #[tokio::test]
    async fn failed_rung1_resolve_does_not_reattempt_within_cooldown() {
        let attempts_before = rung1_cell().lock().await.attempts;
        let a = shared_in_process_embedder(CANONICAL_EMBED_MODEL).await;
        let b = shared_in_process_embedder(CANONICAL_EMBED_MODEL).await;
        let c = shared_in_process_embedder(CANONICAL_EMBED_MODEL).await;
        let attempts_after = rung1_cell().lock().await.attempts;
        // In a bare test process there is no registry → all resolves fail…
        assert!(a.is_none() && b.is_none() && c.is_none());
        // …and the cooldown means three resolves cost at most ONE attempt.
        // (≤ rather than == : another test in the parallel suite may have
        // burned the process-global attempt first — the invariant is "no
        // storm", not "this test owns the counter".)
        assert!(
            attempts_after - attempts_before <= 1,
            "three back-to-back failed resolves must not attempt more than one load \
             (got {} new attempts)",
            attempts_after - attempts_before
        );
    }
