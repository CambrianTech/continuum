#![cfg(test)]
    use super::*;

    // The one model every test here that runs on real weights uses: CONTINUUM_TEST_MODEL, or the small hybrid the
    // validators keep (the architecture family the M5 serves). These tests run only when asked for, so a missing model
    // fails: returning early read as a pass (the learning test on the M5, 2026-12-25).
    fn test_model() -> std::path::PathBuf {
        let path = std::env::var_os("CONTINUUM_TEST_MODEL").map_or_else(|| dirs::home_dir().expect("test: a home").join(".continuum/models/validators/qwen35-0.8b.gguf"), std::path::PathBuf::from); // expect: the test's own precondition
        assert!(path.exists(), "no model at {}: put one there or name one in CONTINUUM_TEST_MODEL", path.display());
        path
    }

    // A model serving as boot would have it: the real disk classes rooted in a temporary home that lasts the process (her
    // blocks live there, never in the node's), a board to lease a gene's memory on, and an engine that settled Ready. One
    // that is refused fails here with its own reason: a test waiting for Ready alone waited forever on a refusal (the M5,
    // 2026-12-25, ten minutes dark).
    async fn serving(path: &std::path::Path, window: u32, streams: std::num::NonZeroU32) -> (Serving, GenerationAllocation, crate::inference::backends::persona_scheduler::Started) {
        serving_as(LlamaCppConfig { model_path: path.to_path_buf(), ..Default::default() }, window, streams).await
    }

    /// The engine production starts for `config` (its minds learn as they serve when it names an in-work policy).
    async fn serving_as(config: LlamaCppConfig, window: u32, streams: std::num::NonZeroU32) -> (Serving, GenerationAllocation, crate::inference::backends::persona_scheduler::Started) {
        use crate::resources::{capacity::{CapacitySource, MockCapacitySource}, daemon::{DaemonConfig, ResourceDaemon}, lease::ResourceKind};
        crate::system_resources::disk_reporters::prepare_writer_fixture().await;
        if ResourceDaemon::global().is_none() {
            let sources = [ResourceKind::Vram, ResourceKind::Ram].map(|kind| std::sync::Arc::new(MockCapacitySource::new(kind, 16 << 30)) as std::sync::Arc<dyn CapacitySource>);
            ResourceDaemon::set_global(ResourceDaemon::start(sources.into(), Vec::new(), DaemonConfig::default()));
        }
        let backend = LlamaCppBackend::load(config).expect("test: the model loads"); // expect: the test's own precondition
        let allocation = GenerationAllocation::new(std::num::NonZeroU32::new(window).expect("test: nonzero"), streams); // expect: the test's own precondition
        let mut started = backend.start_scheduler(allocation).expect("test: the scheduler starts"); // expect: the test's own precondition
        let settled = started.state.wait_for(|state| !matches!(state, crate::inference::backends::persona_scheduler::EngineState::Starting(_))).await.expect("test: the engine settles").clone(); // expect: the test's own precondition
        assert!(settled.ready().is_some(), "the engine did not start: {settled:?}");
        (Serving(Some(backend)), allocation, started)
    }

    /// A test's serving engine. Dropped, it has ended: the process never exits under a thread still freeing its model.
    struct Serving(Option<LlamaCppBackend>);

    impl std::ops::Deref for Serving {
        type Target = LlamaCppBackend;

        fn deref(&self) -> &LlamaCppBackend {
            self.0.as_ref().expect("test: held until it is dropped") // expect: only `drop` takes it
        }
    }

    impl Drop for Serving {
        fn drop(&mut self) {
            drop(self.0.take()); // the last handle: its thread begins to end
            if let Err(panicked) = crate::inference::backends::persona_scheduler::leaving_engines_ended() {
                eprintln!("{panicked}"); // a test failing on its own account says so itself: never a second panic over it
            }
        }
    }

    // what this catches: the KV-per-token cost is derived from the model's
    // REAL dimensions (the rule behind task #46), not a hardcoded "typical"
    // number. A GQA model (n_head_kv << n_head) must cost far less than its
    // query-head count implies — get the formula wrong and the memory budget
    // either OOMs or throttles. Worked example: n_embd=2048, n_head=16 →
    // head_dim=128; n_head_kv=2 → kv_width=256; F16=2B → 256*2 per K and per
    // V = 1024B/layer/token; ×36 layers = 36864 B/token.
    #[test]
    fn kv_bytes_per_token_from_real_dims() {
        let caps = ModelCapabilities::uniform(32768, 36, 16, 2, 2048);
        assert_eq!(
            caps.kv_bytes_per_token(KvCacheType::F16, KvCacheType::F16),
            36864
        );
        // Q8_0 K (1.0625 B/elem) + F16 V (2 B/elem): per layer/token =
        // 256*1.0625 + 256*2 = 272 + 512 = 784 → ×36 = 28224 B/token.
        // (Integer centibyte math: 256*106 + 256*200 = 27136+51200 = 78336
        // centibytes/layer ×36 /100 = 28200 — the .0625 rounds down in the
        // ×100 fixed point, which is the SAFE direction for a budget.)
        assert_eq!(
            caps.kv_bytes_per_token(KvCacheType::Q8_0, KvCacheType::F16),
            28200
        );
        // Degenerate guard: a model that reports zero heads can't be sized;
        // return 0 (caller falls back to the trained ceiling) rather than
        // dividing by zero.
        let bad = ModelCapabilities::uniform(0, 0, 0, 0, 0);
        assert_eq!(
            bad.kv_bytes_per_token(KvCacheType::F16, KvCacheType::F16),
            0
        );
    }

    // what this catches: BigMama's registered 5090 issue 2 (#238) — hybrid
    // KDA/MLA models must be KV-priced from their PER-LAYER geometry, never
    // scalar n_head_kv × n_layer. Fixture: the real Kimi-K3 UD-IQ2 GGUF
    // (scratchpad k3-ud-iq2-tensor-fixture.txt, gist 931517a3): 93 layers,
    // head_count_kv = [0,0,0,1]×23 + [1] (69 recurrent KDA layers with ZERO
    // per-token KV; 24 MLA layers caching ONE compressed head), key_length
    // 576 (kv_lora 512 + rope 64), value_length 74. Honest cost @F16 =
    // 24 × 1 × (576+74) × 2 = 31,200 B/token. The old scalar formula priced
    // this either at 0 (layer-0 KDA scalar) or ~2.6 MB/token (uniform-96-head
    // assumption) — both wrong by orders of magnitude, strangling or OOMing
    // the derived context window.
    #[test]
    fn kv_bytes_per_token_hybrid_kda_mla_per_layer() {
        let kv_layers: Vec<KvLayer> = (0..93u32)
            .map(|il| KvLayer {
                // The fixture's array: every 4th layer (3,7,…,91) plus the
                // final layer 92 is MLA (1 compressed KV head); rest are KDA.
                n_head_kv: if il % 4 == 3 || il == 92 { 1 } else { 0 },
                k_width: 576,
                v_width: 74,
            })
            .collect();
        assert_eq!(
            kv_layers.iter().filter(|l| l.n_head_kv > 0).count(),
            24,
            "fixture sanity: 24 MLA layers"
        );
        let caps = ModelCapabilities {
            n_ctx_train: 1_048_576,
            n_layer: 93,
            n_head: 96,
            n_head_kv: 0, // scalar summary (layer 0 is KDA) — display only
            n_embd: 7168,
            kv_layers,
        };
        assert_eq!(
            caps.kv_bytes_per_token(KvCacheType::F16, KvCacheType::F16),
            31_200
        );
    }

    // what this catches: with NO hand-set context_length, the backend must
    // derive a usable window from the model's real n_ctx_train bounded by real
    // memory — never panic (the old `.expect()`), never blindly allocate the
    // full ceiling (the 262144-token Metal OOM, 2026-04). Proves task #46
    // end-to-end against a real GGUF. Run:
    //   cargo test -p continuum-core --features metal,accelerate,test-fixtures \
    //     --lib inference::backends::llamacpp::tests::effective_context -- --ignored
    #[test]
    #[ignore = "requires the dense base GGUF on disk; run explicitly"]
    fn generation_uses_exact_explicit_context_allocation() {
        let path = dirs::home_dir()
            .unwrap()
            .join(".continuum/models/qwen2.5-coder-3b-instruct-f16.gguf");
        if !path.exists() {
            eprintln!("skip: {} not present", path.display());
            return;
        }
        // No context_length override — force the real-limit derivation path.
        let config = LlamaCppConfig {
            model_path: path,
            ..Default::default()
        };
        let backend = LlamaCppBackend::load(config).expect("load dense base");

        let caps = backend.capabilities();
        assert!(caps.n_ctx_train > 0, "GGUF must report a trained ceiling");
        assert!(
            caps.n_layer > 0 && caps.n_head_kv > 0,
            "real dims populated"
        );

        let tokens = std::num::NonZeroU32::new(512).expect("test allocation");
        assert_eq!(backend.effective_context_length(GenerationAllocation::new(tokens, std::num::NonZeroU32::MIN)), Ok(512));
    }

    // what this catches (the M5, 2026-11-25 17:02Z: Benchy 38 asked, 0 completed, four minds on one
    // Core): a running turn keeping the Core at equal need until it ends, so a short turn from another
    // mind waits out a long answer. Two minds at one urgency: A asks for a long answer, B for a short one
    // just after. Under the lane, B is stepped within her wait bound and finishes while A still decodes.
    //     cargo test -p continuum-engine --features llama/metal --lib a_short_turn_never -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    async fn a_short_turn_never_waits_out_another_minds_long_one() {
        let path = test_model();
        let (backend, allocation, _started) = serving(&path, 2048, std::num::NonZeroU32::MIN).await;
        let turn = |text: &'static str, tokens: usize| {
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
            let prompt = TurnPrompt { text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
            { let her = uuid::Uuid::new_v4(); backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(her, uuid::Uuid::nil())), prompt, tokens, sampler, &[], Vec::new()).expect("test: the turn submits") } // expect: the test's own precondition
        };
        let mut long = turn("<|im_start|>user\nWrite a long story about a lighthouse keeper, in detail.<|im_end|>\n<|im_start|>assistant\n", 256);
        long.until_first_token().await; // her turn is running: the next turn arrives while she decodes
        let short = turn("<|im_start|>user\nSay hi.<|im_end|>\n<|im_start|>assistant\n", 8);
        // the order the two completion events arrive in, never a stopwatch
        let finished = std::sync::atomic::AtomicU8::new(0);
        let rank = || finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (long, short) = tokio::join!(async { (answered(long, "the long turn").await, rank()) }, async { (answered(short, "the short turn").await, rank()) });
        let ((long_answer, long_rank), (short_answer, short_rank)) = (long, short);
        eprintln!("long: {} tokens in {:?} (engine); short: {} tokens in {:?} (engine); finished first: {}", long_answer.facts.generated, long_answer.facts.elapsed, short_answer.facts.generated, short_answer.facts.elapsed, if short_rank < long_rank { "short" } else { "long" });
        assert!(short_rank < long_rank, "the short turn finished while the long one still decoded");
    }

    /// A turn's whole answer, or the test ends: every engine test here waits on a turn this way.
    async fn answered(turn: super::TurnAnswer, what: &str) -> super::Answer {
        match turn.collect().await {
            Ok(answer) => answer,
            Err(refused) => panic!("test: {what} did not answer: {refused}"), // the test's own precondition
        }
    }

    // what this catches (DRIVER-GATEWAY.md "G2: an external session"): an external session's context dropped at the
    // end of each call, so a driver that resends its conversation prefills all of it every time (the report agent on
    // the M5, 2026-12-23: eight calls, zero reused tokens); a session reached by another principal using the same
    // label; and a second call arriving while the first still runs writing over the first's context.
    //     cargo test -p continuum-engine --features llama/metal --lib an_external_session -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    async fn an_external_session_keeps_its_context_between_calls_and_only_for_its_own_key() {
        use crate::inference::backends::persona_scheduler::TurnStream;
        use continuum_base::external_session::{ExternalKey, Principal, SessionId};
        let path = test_model();
        let (backend, allocation, started) = serving(&path, 4096, std::num::NonZeroU32::MIN).await;
        let call = |stream: TurnStream, text: &'static str, tokens: usize| {
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
            let prompt = TurnPrompt { text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
            backend.submit_for_persona(allocation, stream, prompt, tokens, sampler, &[], Vec::new()).expect("test: the turn submits") // expect: the test's own precondition
        };
        const HEAD: &str = "<|im_start|>system\nYou are a careful report writer. Keep every answer short and exact, cite the section you used, and never invent a figure that is not in the material you were given.<|im_end|>\n<|im_start|>user\nSection 1 says the line ran for nine hours and sorted four tonnes of aluminium. Section 2 says two hours were lost to a jammed conveyor. Summarize the shift.<|im_end|>\n<|im_start|>assistant\n";
        const NEXT: &str = "<|im_start|>system\nYou are a careful report writer. Keep every answer short and exact, cite the section you used, and never invent a figure that is not in the material you were given.<|im_end|>\n<|im_start|>user\nSection 1 says the line ran for nine hours and sorted four tonnes of aluminium. Section 2 says two hours were lost to a jammed conveyor. Summarize the shift.<|im_end|>\n<|im_start|>assistant\nNoted.<|im_end|>\n<|im_start|>user\nNow give the tonnes per productive hour.<|im_end|>\n<|im_start|>assistant\n";
        const CHANGED: &str = "<|im_start|>system\nYou are a careful report writer. Keep every answer short and exact, cite the section you used, and never invent a figure that is not in the material you were given.<|im_end|>\n<|im_start|>user\nSection 1 says the line ran for nine hours and sorted four tonnes of aluminium. Section 2 says two hours were lost to a jammed conveyor. Summarize the shift.<|im_end|>\n<|im_start|>assistant\nNoted.<|im_end|>\n<|im_start|>user\nWhich section mentions the conveyor? Answer with the section number only.<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n";
        let (issuer, other) = (Principal::from_digest([1; 32]), Principal::from_digest([2; 32]));
        let label = SessionId::from_digest([9; 32]);
        let (session, same_label_elsewhere) = (TurnStream::External(ExternalKey::of(&issuer, &label)), TurnStream::External(ExternalKey::of(&other, &label)));

        let first = answered(call(session, HEAD, 8), "the first call").await;
        assert_eq!(first.facts.reused_tokens, 0, "a session's first call is a measured cold start");
        let second = answered(call(session, NEXT, 8), "the second call").await;
        eprintln!("first: prompt {} reused {}; second: prompt {} reused {}", first.facts.prompt_tokens, first.facts.reused_tokens, second.facts.prompt_tokens, second.facts.reused_tokens);
        assert!(second.facts.reused_tokens > 0, "its next call prefills only past what the session already holds");
        assert!(second.facts.reused_tokens <= first.facts.prompt_tokens, "and never claims more than the two prompts share");

        let stranger = answered(call(same_label_elsewhere, NEXT, 8), "the other principal's call").await;
        assert_eq!(stranger.facts.reused_tokens, 0, "the same label from another principal is another session: nothing of ours reaches it");

        // one writer: a call that arrives while the session's own call is running runs beside it, cold, and the session
        // is still whole for the call after both
        let mut long = call(session, NEXT, 96);
        long.until_first_token().await;
        let overlapping = answered(call(session, NEXT, 8), "the overlapping call").await;
        assert_eq!(overlapping.facts.reused_tokens, 0, "the overlapping call does not continue or write the session it overlaps");
        answered(long, "the long call").await;
        let after = answered(call(session, NEXT, 8), "the call after").await;
        assert!(after.facts.reused_tokens >= second.facts.reused_tokens, "the session kept what its own call wrote: {} reused", after.facts.reused_tokens);

        // a caller that goes away mid-answer: its turn ends at the engine's own next step, never by the session being
        // torn from under it, and the session is whole for the calls after
        let mut abandoned = call(session, NEXT, 96);
        abandoned.until_first_token().await;
        drop(abandoned);
        answered(call(session, NEXT, 8), "the call beside the abandoned one").await;
        let resumed = answered(call(session, NEXT, 8), "the call after the abandoned one").await;
        assert!(resumed.facts.reused_tokens >= second.facts.reused_tokens, "an abandoned call leaves the session resumable: {} reused", resumed.facts.reused_tokens);

        // memory pressure: with the room the pager plans parked minds into capped to nothing, the idle session's pages
        // are let go by the pager's own relief (read back from the fork, never the plan). Nothing of hers is deleted,
        // so with the cap lifted her next call still resumes, and a principal never seen starts cold.
        // the mind last on the Core stays bound, and a bound mind is never let go: another session's call parks ours
        answered(call(same_label_elsewhere, NEXT, 8), "the call that takes the Core").await;
        let hers = continuum_persona_engine::persona::PersonaId(ExternalKey::of(&issuer, &label).id());
        let (said, mut relieved) = tokio::sync::mpsc::unbounded_channel();
        assert!(crate::inference::backends::persona_scheduler::limit_parked_room(&tokio::runtime::Handle::current(), Some((0, said))), "the node's pager runs here");
        let pass = relieved.recv().await.expect("test: the pager says its capped pass"); // expect: the test's own precondition
        eprintln!("capped pass: {pass:?}");
        let continuum_persona_llama::kv_pager::Relieved::Measured { let_go } = pass else { panic!("test: this device views minds' pages, so relief measures") }; // the test's own precondition
        let gave = let_go.iter().find(|(mind, _)| *mind == hers).map(|(_, bytes)| *bytes);
        assert!(gave.is_some_and(|bytes| bytes > 0), "the idle session's pages were actually let go: {let_go:?}");
        assert!(crate::inference::backends::persona_scheduler::limit_parked_room(&tokio::runtime::Handle::current(), None));
        // reuse alone cannot catch a stale answer: the call after eviction asks something new after the shared prefix,
        // greedy, and must write exactly what a caller with nothing held writes for the same prompt
        let exact = |stream: TurnStream| {
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler"); // expect: the test's own precondition
            let prompt = TurnPrompt { text: super::PromptText::Whole { text: CHANGED, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
            backend.submit_for_persona(allocation, stream, prompt, 16, sampler, &[], Vec::new()).expect("test: the turn submits") // expect: the test's own precondition
        };
        let evicted = answered(exact(session), "the call after eviction").await;
        let cold = answered(exact(TurnStream::External(ExternalKey::of(&Principal::from_digest([3; 32]), &label))), "a principal never seen").await;
        eprintln!("after eviction: prompt {} reused {}; cold: reused {}; wrote {:?}", evicted.facts.prompt_tokens, evicted.facts.reused_tokens, cold.facts.reused_tokens, evicted.text);
        assert_eq!(cold.facts.reused_tokens, 0, "eviction and return leave callers apart");
        assert!(evicted.facts.reused_tokens > 0, "an evicted session still resumes from what it holds");
        assert!(evicted.facts.prompt_tokens - evicted.facts.reused_tokens > 1, "and prefills the new tail: {} of {}", evicted.facts.reused_tokens, evicted.facts.prompt_tokens);
        assert_eq!(evicted.ids, cold.ids, "what it writes from evicted-and-returned pages is what a cold caller writes");
        drop(started);
        drop(backend);
        crate::inference::backends::persona_scheduler::engines_left().expect("test: the engine left cleanly"); // expect: the test's own precondition
    }

    // what this catches (the M5, 2026-12-25 01:24-03:49Z: 16 moves between two rooms prefilled 539,039 tokens again,
    // half of everything the Core prefilled): every open room of a mind continuing one stream, so the room she comes
    // back to finds the other room's context where its own was and prefills all of it; or a room's stream reached by
    // another mind in that room. IN-PROCESS-LEARNING.md's focus switch: warm a view, take a turn in another room,
    // return.
    //     cargo test -p continuum-engine --features llama/metal --lib a_mind_moving_between_two_rooms -- --ignored --nocapture
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    async fn a_mind_moving_between_two_rooms_resumes_each_rooms_own_context() {
        use crate::inference::backends::persona_scheduler::TurnStream;
        use continuum_base::mind_room::Stream;
        let path = test_model();
        let (backend, allocation, started) = serving(&path, 4096, std::num::NonZeroU32::MIN).await;
        // her view of a room, kept as a checkpoint at its end, then what the act asks past it
        let act = |who: uuid::Uuid, room: uuid::Uuid, view: &str, ask: &str| {
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler"); // expect: the test's own precondition
            let text = format!("{view}{ask}");
            let prompt = TurnPrompt { text: super::PromptText::Whole { text: &text, stable_prefix: Some(view), settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
            backend.submit_for_persona(allocation, TurnStream::Resident(Stream::of(who, room)), prompt, 8, sampler, &[], Vec::new()).expect("test: the turn submits") // expect: the test's own precondition
        };
        const WORK: &str = "<|im_start|>system\nYou are a careful engineer reading a scheduler. The lane steps one mind at a time, a swap is a pointer on unified memory, and a mind's context only ever appends within an epoch. Answer in one short sentence and name the part you mean.<|im_end|>\n<|im_start|>user\nThe lane preempts at every step under a one second wait bound. The pager keeps the parked minds' most reused pages resident and lets the rest go a page at a time. Read both rules before you answer.<|im_end|>\n";
        const TALK: &str = "<|im_start|>user\nNotes from the garden room: the river rose twice in spring, the mill wheel was turned by hand until the new sluice was cut, and the orchard was replanted with late apples after the frost took the early ones.<|im_end|>\n";
        const ASK: &str = "<|im_start|>user\nSay what you just read in five words.<|im_end|>\n<|im_start|>assistant\n";
        let (her, another) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let (work, talk) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());

        let first_work = answered(act(her, work, WORK, ASK), "her first act at work").await;
        let first_talk = answered(act(her, talk, TALK, ASK), "her first act in the other room").await;
        assert_eq!((first_work.facts.reused_tokens, first_talk.facts.reused_tokens), (0, 0), "each room of hers starts from nothing of the other's");
        // back and forth: each return holds that room's view, and only what the act adds past it is prefilled
        let more_work = format!("{WORK}<|im_start|>user\nOne more rule: a context is a queue, so its head never changes.<|im_end|>\n");
        let back_at_work = answered(act(her, work, &more_work, ASK), "her return to work").await;
        let more_talk = format!("{TALK}<|im_start|>user\nAnd the well was dug the year after.<|im_end|>\n");
        let back_in_talk = answered(act(her, talk, &more_talk, ASK), "her return to the other room").await;
        for (name, first, back) in [("work", &first_work, &back_at_work), ("the other room", &first_talk, &back_in_talk)] {
            let fresh = back.facts.prompt_tokens - back.facts.reused_tokens;
            eprintln!("{name}: first prompt {}; her return: prompt {} reused {} fresh {fresh}", first.facts.prompt_tokens, back.facts.prompt_tokens, back.facts.reused_tokens);
            assert!(back.facts.reused_tokens * 2 > first.facts.prompt_tokens, "her return to {name} resumes the view that room held: {} reused of the {} her first act there sent", back.facts.reused_tokens, first.facts.prompt_tokens);
            assert!(fresh < back.facts.reused_tokens, "and prefills only what the act adds: {fresh} fresh beside {} reused", back.facts.reused_tokens);
        }
        // another mind in the same room has her own stream there
        let theirs = answered(act(another, work, &more_work, ASK), "another mind's act in the same room").await;
        assert_eq!(theirs.facts.reused_tokens, 0, "a room's stream is one mind's: nothing of hers reaches another mind there");
        drop(started);
        drop(backend);
        crate::inference::backends::persona_scheduler::engines_left().expect("test: the engine left cleanly"); // expect: the test's own precondition
    }

    /// L2's validator (IN-PROCESS-LEARNING.md): a resident learns between her turns through the
    /// node's LearnPort, on the real engine, and every outcome is heard on learning/said.
    mod learn_port {
        use super::*;
        use crate::inference::learning::{
            Fit, GenerationOutcome, LearnPort, Learning, Lesson, Measure, Said, Seat, SeatId, SeatState, ShadowSource, StepId, StepOutcome, LEARNING_SAID,
        };
        use continuum_flow::dataflow::Event;
        use continuum_flow::{Qos, Stage};
        use std::sync::atomic::{AtomicU64, Ordering};

        /// Room for any seat: a fit that never collapses a lesson.
        const ROOM: Fit = Fit { vram: u64::MAX, ram: u64::MAX };

        /// What the test hears on learning/said, handed to its channel.
        struct Heard(tokio::sync::mpsc::UnboundedSender<Arc<Said>>);

        impl Stage for Heard {
            type Input = Event<Said>;
            const QOS: Qos = Qos::Background;
            async fn handle(&mut self, event: Event<Said>) {
                if self.0.send(event.value).is_err() {
                    eprintln!("the test stopped hearing learning/said");
                }
            }
        }

        #[derive(Default)]
        struct Counted(Arc<AtomicU64>);
        impl llama::OptimizerLease for Counted {
            fn admit(&self, _: llama::Slot, bytes: u64) -> bool {
                self.0.fetch_add(bytes, Ordering::SeqCst);
                true
            }
            fn release(&self, _: llama::Slot, bytes: u64) {
                self.0.fetch_sub(bytes, Ordering::SeqCst);
            }
        }

        struct Open;
        impl llama::ReplyAdmission for Open {
            fn workspace(&self, _: llama::BufferType, _: u64, _: u64) -> bool {
                true
            }
        }

        /// The next thing the engine said that is not a cost (`Said::Walked`, `Said::Worked`).
        async fn next(heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>) -> Said {
            loop {
                match next_said(heard).await {
                    Said::Walked { .. } | Said::Worked { .. } => {}
                    said => return said,
                }
            }
        }

        async fn next_said(heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>) -> Said {
            Arc::unwrap_or_clone(tokio::time::timeout(std::time::Duration::from_secs(120), heard.recv()).await.expect("test: the engine says within 120 s").expect("test: the stream is open"))
        }

        fn lesson() -> Lesson {
            lesson_answering("Topeka.")
        }

        /// Her lesson with `answer` as the reply it teaches.
        fn lesson_answering(answer: &str) -> Lesson {
            Lesson {
                // her framing is the system message her prompt carries: with none, the template adds its own default
                // and the lesson would share one token with what she holds
                messages: vec![serde_json::json!({"role": "system", "content": "You are Benchy."}), serde_json::json!({"role": "user", "content": "What is the capital of Kansas?"}), serde_json::json!({"role": "assistant", "content": answer})],
                tools: None,
            }
        }

        // what this catches: in-place learning that never reaches the engine serving her (the M5 and
        // the 5090 learned nothing: the trainer spoke HTTP to an engine that is in-process), a seat
        // that skips its measure before it allocates, a lesson that does not train, or a resident
        // whose next turn fails after she learned.
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "runs on real weights (test_model); run explicitly"]
        async fn a_resident_learns_between_her_turns_through_the_learn_port() {
            let path = test_model();
            let (backend, allocation, _started) = serving(&path, 2048, std::num::NonZeroU32::MIN).await;

            let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero")));
            let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero"));

            let her = uuid::Uuid::new_v4(); // only her turn says where she is, as in production
            let turn = |text: &'static str| {
                let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler");
                backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(her, uuid::Uuid::nil())), TurnPrompt { text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() }, 8, sampler, &[], Vec::new())
            };
            let prompt = "<|im_start|>system\nYou are Benchy.<|im_end|>\n<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n<|im_start|>assistant\n";
            asked(&backend, allocation, her, prompt).await;

            let seat = SeatId(uuid::Uuid::new_v4());
            let fresh = crate::inference::learning::FreshShadow { name: "validator".into(), rank: 8, alpha: 16.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, seed: 42 };
            let optimizer = llama::Optimizer::AdamW { learning_rate: 5e-3, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 };
            let port: &dyn LearnPort = &*backend;
            assert!(port.tell(Learning::Measure(Measure { seat, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for: lesson() })).is_ok());
            match next(&mut heard).await {
                Said::Seat { state: SeatState::Measured { weights }, .. } => assert!(weights.iter().map(|row| row.bytes).sum::<u64>() > 0, "the weights are measured"),
                other => panic!("expected Measured, heard {other:?}"),
            }
            // Out of order: a Seat before its Load is rejected, and the seat keeps what it holds.
            assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted::default()) })).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Kept { .. }, .. }), "a Seat before its Load is kept, never ended");
            assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
            let (within, tile) = match next(&mut heard).await {
                Said::Seat { state: SeatState::Loaded { price, lesson_rows, .. }, .. } => {
                    assert!(!price.optimizer.is_empty() && !price.workspace.is_empty(), "optimizer and workspace measured");
                    (lesson_rows, price.tile)
                }
                other => panic!("expected Loaded, heard {other:?}"),
            };
            // told again (a smaller fit, when what it measured no longer leases), it is measured again and never reloaded
            assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
            match next(&mut heard).await {
                Said::Seat { state: SeatState::Loaded { price, .. }, .. } => assert_eq!(price.tile, tile, "the same fit is the same tile"),
                other => panic!("expected Loaded again, heard {other:?}"),
            }
            let charged = Arc::new(AtomicU64::new(0));
            assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted(Arc::clone(&charged))) })).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Seated { .. }, .. }), "seated");

            let mut losses = Vec::new();
            for _ in 0..4 {
                let step = StepId(uuid::Uuid::new_v4());
                assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: lesson(), within, tile, admission: Box::new(Open) })).is_ok());
                match next(&mut heard).await {
                    Said::Step { step: said, outcome: StepOutcome::Learned { loss, .. }, .. } if said == step => losses.push(loss.expect("test: a learned step reports its loss")),
                    other => panic!("expected Learned, heard {other:?}"),
                }
            }
            eprintln!("losses through the port: {losses:?}");
            assert!(losses[losses.len() - 1] < losses[0], "the lesson trains through the port: {losses:?}");
            assert!(charged.load(Ordering::SeqCst) > 0, "the optimizer's bytes were charged to its lease view");

            let answer = turn(prompt).expect("test: her next turn submits").collect().await.expect("test: her next turn answers after she learned");
            eprintln!("her turn after learning: {:?}", answer.text);

            let generation = || std::env::temp_dir().join(format!("learn-port-validator-{}", seat.0));
            assert!(port.tell(Learning::Checkpoint { seat, into: generation(), binding: "validator".into() }).is_ok());
            match next(&mut heard).await {
                Said::Generation { outcome: GenerationOutcome::Saved { steps, .. }, .. } => assert!(steps >= 4, "the generation holds every step: {steps}"),
                other => panic!("expected Saved, heard {other:?}"),
            }
            assert!(port.tell(Learning::Release { seat }).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "released");
            // A shadow loaded but never seated is released whole, and a seat never told is released too.
            let loaded = SeatId(uuid::Uuid::new_v4());
            let fresh = crate::inference::learning::FreshShadow { name: "loaded".into(), rank: 4, alpha: 8.0, targets: vec!["attn_q".into()], top_layers: 0, seed: 7 };
            assert!(port.tell(Learning::Measure(Measure { seat: loaded, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for: lesson() })).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Measured { .. }, .. }));
            // what this catches (the 5090, 2026-11-26: a lesson measured past the whole device was parked; Codex
            // 2026-12-08: a zero fit kept the whole tile): a seat with no room beside its weights learns her reply
            // in one-row tiles, her whole lesson still read, and the trainer's hold decides what that costs.
            assert!(port.tell(Learning::Load { seat: loaded, fit: Fit { vram: 0, ram: 0 } }).is_ok());
            match next(&mut heard).await {
                Said::Seat { state: SeatState::Loaded { price, lesson_rows, .. }, .. } => {
                    assert_eq!(price.tile.get(), 1, "no room: her reply learns one row per tile");
                    assert!(lesson_rows > price.tile, "no room: her whole lesson is still read");
                }
                other => panic!("expected Loaded, heard {other:?}"),
            }
            // A repeated Measure whose lesson cannot render (no reply of hers) on that loaded seat keeps it.
            let unrenderable = Lesson { messages: vec![serde_json::json!({"role": "user", "content": "no reply"})], tools: None };
            let refit = crate::inference::learning::FreshShadow { name: "loaded".into(), rank: 4, alpha: 8.0, targets: vec!["attn_q".into()], top_layers: 0, seed: 7 };
            assert!(port.tell(Learning::Measure(Measure { seat: loaded, mind: continuum_persona_engine::persona::PersonaId(her), shadow: ShadowSource::Fresh(refit), optimizer, sized_for: unrenderable })).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Kept { .. }, .. }), "a malformed repeat Measure on a loaded seat keeps it, never ends it");
            assert!(port.tell(Learning::Release { seat: loaded }).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "a loaded shadow is released");
            assert!(port.tell(Learning::Release { seat: SeatId(uuid::Uuid::new_v4()) }).is_ok());
            assert!(matches!(next(&mut heard).await, Said::Seat { state: SeatState::Released, .. }), "a seat never told holds nothing");
            if let Err(kept) = std::fs::remove_dir_all(generation()) {
                eprintln!("the validator's generation stays at {}: {kept}", generation().display());
            }
        }

        // what this catches (Codex on c2d7a457 and 67af8fb2): a learn step that re-decoded her served tail
        // under the shadow, so she then served from KV it computed; a hybrid's learn refused because her
        // recurrent state was past the served prefix; and her prefix prefilled again under genes she was
        // not served with. She serves under a learned gene that changes her answers, her history runs on
        // past an older lesson, she learns it (Learned twice), and her next turn under the same gene
        // answers exactly as a mind that never learned answers the same history along her resume path (greedy). She reuses her
        // served prefix, more than nothing: never a cold replay. (How much the mind that never learned
        // reuses differs by architecture: a hybrid resumes only at a checkpoint.)
        //     cargo test -p continuum-engine --features metal --lib an_older_lesson -- --ignored --nocapture
        //     CONTINUUM_TEST_MODEL=<another GGUF> for another architecture
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "runs on real weights (test_model); run explicitly"]
        async fn an_older_lesson_learned_under_her_genes_leaves_her_answering_as_a_mind_that_never_learned() {
            let path = test_model();
            eprintln!("model: {}", path.display());
            let (backend, allocation, started) = serving(&path, 4096, std::num::NonZeroU32::MIN).await;
            let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero")));
            let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero"));
            let port: &dyn LearnPort = &*backend;

            // a serving gene that changes answers: a shadow learned for a throwaway mind, saved. She has one turn first:
            // a lesson binds the stream she is on, and a mind no turn has come from has none
            let gene_dir = std::env::temp_dir().join(format!("served-gene-{}", uuid::Uuid::new_v4()));
            let throwaway = uuid::Uuid::new_v4();
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler");
            let hello = TurnPrompt { text: super::PromptText::Whole { text: "<|im_start|>user\nHello.<|im_end|>\n<|im_start|>assistant\n", stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
            backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(throwaway, uuid::Uuid::nil())), hello, 4, sampler, &[], Vec::new())
                .expect("test: the throwaway mind's turn submits").collect().await.expect("test: the throwaway mind's turn answers"); // cold: awaits the fixture's one turn, no copy
            learned(port, &mut heard, Learns { mind: throwaway, steps: 3, into: Some(&gene_dir) }).await;
            let served = backend
                .wear_gene(&crate::inference::backends::persona_scheduler::Gene { id: "served".to_string(), path: gene_dir.join("adapter.gguf"), scale: 1.0 })
                .expect("test: the gene loads");

            // her view as the lesson renders it (they share a prefix), then a view sharing nothing with it
            // (Codex on #6260: a served prefix of 0 with no checkpoint there)
            for (view, shares) in [("<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n", true), ("Notes on the river and the mill beside it.\n", false)] {
                // greedy, under the gene, her view kept as a checkpoint at its end
                let turn = |who: uuid::Uuid, text: &str| {
                    let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler");
                    let prompt = TurnPrompt { text: super::PromptText::Whole { text, stable_prefix: Some(view), settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
                    backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil())), prompt, 16, sampler, &[], vec![served.clone()]).expect("test: the turn submits")
                };
                let (her, never) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
                let ask = |history: &str, said: &str, question: &str| format!("{history}{said}<|im_end|>\n<|im_start|>user\n{question}<|im_end|>\n<|im_start|>assistant\n");
                let first = format!("{view}<|im_start|>user\nAnswer in one word.<|im_end|>\n<|im_start|>assistant\n");
                let a1 = turn(her, &first).collect().await.expect("test: her first turn answers");
                let _ = turn(never, &first).collect().await.expect("test: the other mind's first turn answers");
                let second = ask(&first, &a1.text, "And of Kentucky?");
                let a2 = turn(her, &second).collect().await.expect("test: her second turn answers");
                let _ = turn(never, &second).collect().await.expect("test: the other mind's second turn answers");

                // she learns the older lesson while her history has run on past it
                learned(port, &mut heard, Learns { mind: her, steps: 2, into: None }).await;

                let third = ask(&second, &a2.text, "And of Ohio?");
                let hers = turn(her, &third).collect().await.expect("test: her next turn answers");
                let theirs = turn(never, &third).collect().await.expect("test: the other mind's next turn answers");
                // A mind that never learned, brought down her resume path, answers as she does. On a hybrid
                // a re-prefill from a checkpoint is not bit-identical to a history decoded token by token,
                // so a greedy answer can differ by a token between the two paths (the M5's Qwen3.6-35B,
                // 2026-11-26: "<think>\n\nTopeka" re-prefilled from the view against "<think>Topeka"
                // appended); the control takes her path. Sharing the view, she rewinds to its checkpoint, as
                // a mind does after a detour that keeps only the view; sharing nothing, she restarts cold.
                let control = uuid::Uuid::new_v4();
                if shares {
                    let _ = turn(control, &first).collect().await.expect("test: the control's first turn answers");
                    let detour = format!("{view}<|im_start|>user\nSomething else.<|im_end|>\n<|im_start|>assistant\n");
                    let _ = turn(control, &detour).collect().await.expect("test: the control's detour answers");
                }
                let same_path = turn(control, &third).collect().await.expect("test: the control's next turn answers");
                eprintln!("view {view:?}: after learning {:?} (reused {} of {}); never learned, her path {:?} (reused {}); never learned, appended {:?} (reused {})", hers.text, hers.facts.reused_tokens, hers.facts.prompt_tokens, same_path.text, same_path.facts.reused_tokens, theirs.text, theirs.facts.reused_tokens);
                assert_eq!(hers.text, same_path.text, "under the same gene she answers as a mind that never learned");
                // sharing a prefix with the lesson, she resumes from it: never a cold replay. (On the single
                // Core an attention-only mind keeps the tail she held past the lesson and reuses it too; a
                // hybrid resumes at her served prefix and prefills the rest under her genes.)
                assert!(!shares || hers.facts.reused_tokens > 0, "she reuses her served prefix when she has one");
            }
            if let Err(kept) = std::fs::remove_dir_all(&gene_dir) {
                eprintln!("the served gene stays at {}: {kept}", gene_dir.display());
            }
        }

        // what this catches (the M5, 2026-12-25 18:07Z and 18:32Z: one lesson held the Core 241.7 s and 246.3 s, a turn
        // waiting 265.6 s behind it): a walk that cannot leave the Core between its units, or one that learns another
        // step when it does. On a Core with fewer streams than minds, her reply of several tiles learns three steps alone, then three
        // more on a fresh shadow of the same seed while two minds never stop asking: their turns
        // move the lesson's sequence out and its next unit binds it back, on whichever stream is free. The walk says it ran in more than one
        // visit, the other mind was answered while it was open, and each step's loss is the lone walk's: the second
        // and third losses are read after the earlier updates, so equal losses are equal updates.
        // The engine is the one production starts, its minds learning as they serve, and the other mind's turns are
        // what she lived (each appended to her last generation), so her rows are ones in-work learning labels (the
        // M5, 2026-12-25 19:04Z, acf45af96f: a labelled step between two units reselected the context's shadow under
        // the open walk; found by reading, before any walk ran).
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "runs on real weights (test_model); run explicitly"]
        async fn a_walk_pauses_for_every_turn_and_learns_the_step_it_learns_alone() {
            let in_work = crate::inference::learning::InWorkPolicy { rank: 4, alpha: 8.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, optimizer: llama::Optimizer::AdamW { learning_rate: 1e-4, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 } };
            let config = LlamaCppConfig { model_path: test_model(), in_work: Some(in_work), ..Default::default() };
            // two streams and four minds (her, two others, the lesson's own stream), as a node with fewer streams than
            // minds runs: a turn takes the stream the lesson left, and the lesson returns on the other one
            // (the M5, 2026-12-25 19:22Z, bd744bcdcd: rebind=OtherSequence under an open reply that still named its
            // first sequence; "inconsistent sequence positions", the seat quarantined. One stream never showed it.)
            let (backend, allocation, _started) = serving_as(config, 8192, std::num::NonZeroU32::new(2).expect("test: nonzero")).await; // expect: a nonzero literal
            let (tx, mut heard) = tokio::sync::mpsc::unbounded_channel();
            let (input, _worker) = continuum_flow::spawn_stage(Heard(tx), continuum_flow::Capacity::granted(std::num::NonZeroUsize::new(64).expect("test: nonzero"))); // expect: a nonzero literal
            let _subscribed = continuum_sage::component::node().subscribe::<Said>(LEARNING_SAID).attach(&input, std::num::NonZeroUsize::new(64).expect("test: nonzero")); // expect: a nonzero literal
            let (her, other, third) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
            let hers = "<|im_start|>system\nYou are Benchy.<|im_end|>\n<|im_start|>user\nWhat is the capital of Kansas?<|im_end|>\n<|im_start|>assistant\n";
            let theirs = RIVERS;
            asked(&backend, allocation, her, hers).await;
            let first = asked(&backend, allocation, other, theirs).await;
            // her answers are two tokens, so her turns are mostly the rows she lived: prefill between the walk's units
            let follows = |generation| Ask { who: other, text: super::PromptText::After { generation, tail: "<|im_end|>\n<|im_start|>user\nAnd lakes?<|im_end|>\n<|im_start|>assistant\n" }, most: 2 };
            let long = || lesson_answering("Topeka is the capital of Kansas. It sits on the Kansas River in Shawnee County, in the northeast of the state, and has been the capital since statehood in 1861.");
            let port: &dyn LearnPort = &*backend;
            let tile = std::num::NonZeroU32::new(8).expect("test: nonzero"); // expect: a nonzero literal
            // three steps of the long lesson on a fresh shadow of one seed, in tiles of eight rows: each step's loss and
            // what its walk cost
            async fn three(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, taught: Taught<'_>) -> Vec<(f64, crate::inference::learning::Walked)> {
                let Seating { seat, within, .. } = seated(port, heard, taught.mind, (taught.lesson)()).await;
                let mut steps = Vec::new();
                while steps.len() < 3 {
                    let step = StepId(uuid::Uuid::new_v4());
                    assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: (taught.lesson)(), within, tile: taught.tile, admission: Box::new(Open) })).is_ok());
                    let mut cost = None;
                    loop {
                        match next_said(heard).await {
                            Said::Walked { walked, .. } => cost = Some(walked),
                            Said::Step { outcome: StepOutcome::Learned { loss, .. }, .. } => {
                                steps.push((loss.expect("test: a learned step reports its loss"), cost.expect("test: a walk says its cost before its outcome"))); // expect: the test's own precondition
                                break;
                            }
                            // a turn waited between two batches of its context: told again
                            Said::Step { outcome: StepOutcome::Unchanged, .. } => break,
                            Said::Worked { .. } => {} // the seat's own, said just after its Seated
                            other => panic!("expected Walked then Learned, heard {other:?}"),
                        }
                    }
                }
                assert!(port.tell(Learning::Release { seat }).is_ok());
                assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Released, .. }));
                steps
            }
            let taught = || Taught { mind: her, lesson: &long, tile };
            let alone = three(port, &mut heard, taught()).await;
            let learning = std::sync::atomic::AtomicBool::new(true);
            let asks = async {
                let (mut turns, mut last) = (0, first);
                while learning.load(Ordering::SeqCst) {
                    last = put(&backend, allocation, follows(last)).await;
                    asked(&backend, allocation, her, hers).await;
                    asked(&backend, allocation, third, theirs).await;
                    turns += 3;
                }
                turns
            };
            let beside = async {
                let steps = three(port, &mut heard, taught()).await;
                learning.store(false, Ordering::SeqCst);
                steps
            };
            let (answered, beside) = tokio::join!(asks, beside);
            assert!(alone.iter().all(|(_, walked)| walked.units > 3), "her reply walks in several units: {alone:?}");
            assert!(answered > 0, "the other mind was answered while the seat learned");
            assert!(beside.iter().any(|(_, walked)| walked.visits > 1 && walked.beside > 0), "turns stepped between a walk's units: {beside:?}");
            assert!(alone.iter().all(|(_, walked)| walked.beside == 0), "no turn steps beside a walk alone: {alone:?}");
            for ((lone, _), (shared, _)) in alone.iter().zip(&beside) {
                assert!((lone - shared).abs() <= 1e-4 * lone.abs(), "the same step beside turns as alone: {alone:?} against {beside:?}");
            }
            // what this catches (Cormac on #6591 at 666c2d718f): a Release told while the walk is parked with its
            // stream out drained it and then bound it. Native code had ended the reply at the drain, the next step
            // failed, and the context was quarantined: no seat learned again until the engine restarted. Each round
            // tells a lesson to an idle engine (its walk opens), three minds ask at once on the two streams (the
            // walk parks and its stream is taken), and its seat's Release is told once one of them is answered;
            // rounds go on until one walk was cancelled with its stream out (Refused: nothing applied). Then a fresh
            // seat learns the lone walk's three steps. (A Release told with the lesson cancels it bound: Unchanged.)
            let (mut away, mut ends) = (false, Vec::new());
            for _ in 0..16 {
                let Seating { seat, within, .. } = seated(port, &mut heard, her, long()).await;
                assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step: StepId(uuid::Uuid::new_v4()), lesson: long(), within, tile, admission: Box::new(Open) })).is_ok());
                let first_answered = async {
                    asked(&backend, allocation, other, theirs).await;
                    assert!(port.tell(Learning::Release { seat }).is_ok());
                };
                let asks = async { tokio::join!(first_answered, asked(&backend, allocation, her, hers), asked(&backend, allocation, third, theirs)) };
                let released = async {
                    loop {
                        match next_said(&mut heard).await {
                            Said::Seat { state: SeatState::Released, .. } => break,
                            Said::Walked { .. } | Said::Worked { .. } => {}
                            Said::Step { outcome, .. } => ends.push(outcome),
                            other => panic!("a released walk ends and its seat is released, heard {other:?}"),
                        }
                    }
                };
                tokio::join!(asks, released);
                away = ends.iter().any(|outcome| matches!(outcome, StepOutcome::Refused { .. }));
                if away {
                    break;
                }
            }
            assert!(away, "a Release found a walk parked with its stream out: {ends:?}");
            let after = three(port, &mut heard, taught()).await;
            for ((lone, _), (later, _)) in alone.iter().zip(&after) {
                assert!((lone - later).abs() <= 1e-4 * lone.abs(), "a seat learns after a walk was released parked: {alone:?} against {after:?}");
            }
        }

        /// What a shadow learns: whose, how many steps (each must say Learned), and where its generation
        /// is saved, when it is.
        struct Learns<'a> {
            mind: uuid::Uuid,
            steps: usize,
            into: Option<&'a std::path::Path>,
        }

        const RIVERS: &str = "<|im_start|>user\nTell me about rivers.<|im_end|>\n<|im_start|>assistant\n";

        /// One resident's whole turn on `text`, asked as her room asks it with no genes worn, and answered.
        async fn asked(backend: &Serving, allocation: GenerationAllocation, who: uuid::Uuid, text: &str) -> crate::ai::RequestId {
            put(backend, allocation, Ask { who, text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, most: 48 }).await
        }

        /// A turn a test asks: whose, its prompt, and the most tokens she answers in.
        struct Ask<'a> {
            who: uuid::Uuid,
            text: super::PromptText<'a>,
            most: usize,
        }

        /// One turn of a resident in her room, answered: the request it was, for the turn that follows it.
        async fn put(backend: &Serving, allocation: GenerationAllocation, ask: Ask<'_>) -> crate::ai::RequestId {
            let Ask { who, text, most } = ask;
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
            let request = crate::ai::RequestId::mint();
            let prompt = TurnPrompt { text, urgency: continuum_sage::component::Urgency::Want, request };
            let stream = crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil()));
            let turn = backend.submit_for_persona(allocation, stream, prompt, most, sampler, &[], Vec::new()).expect("test: the turn submits"); // expect: the test's own precondition
            turn.collect().await.expect("test: the turn is answered"); // expect: the test's own precondition
            request
        }

        /// Whose lesson a walk teaches, and the rows a tile of its reply learns at once.
        struct Taught<'a> {
            mind: uuid::Uuid,
            lesson: &'a dyn Fn() -> Lesson,
            tile: std::num::NonZeroU32,
        }

        /// A fresh shadow of one seed measured for `sized_for`, loaded and seated for `mind`.
        async fn seated(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, mind: uuid::Uuid, sized_for: Lesson) -> Seating {
            let seat = SeatId(uuid::Uuid::new_v4());
            let fresh = crate::inference::learning::FreshShadow { name: format!("shadow-{}", seat.0), rank: 8, alpha: 16.0, targets: vec!["attn_q".into(), "attn_v".into()], top_layers: 0, seed: 42 };
            let optimizer = llama::Optimizer::AdamW { learning_rate: 5e-3, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 };
            assert!(port.tell(Learning::Measure(Measure { seat, mind: continuum_persona_engine::persona::PersonaId(mind), shadow: ShadowSource::Fresh(fresh), optimizer, sized_for })).is_ok());
            assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Measured { .. }, .. }));
            assert!(port.tell(Learning::Load { seat, fit: ROOM }).is_ok());
            let Said::Seat { state: SeatState::Loaded { lesson_rows: within, price, .. }, .. } = next(heard).await else { panic!("expected Loaded") };
            assert!(port.tell(Learning::Seat(Seat { seat, lease: Box::new(Counted::default()) })).is_ok());
            assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Seated { .. }, .. }));
            Seating { seat, within, tile: price.tile }
        }

        /// A seat a test seated: the lesson rows it was measured for and the tile it was priced at.
        struct Seating {
            seat: SeatId,
            within: std::num::NonZeroU32,
            tile: std::num::NonZeroU32,
        }

        /// A fresh shadow seated, learned and saved as `learns` says, then released.
        async fn learned(port: &dyn LearnPort, heard: &mut tokio::sync::mpsc::UnboundedReceiver<Arc<Said>>, learns: Learns<'_>) {
            let Learns { mind, steps, into } = learns;
            let Seating { seat, within, tile } = seated(port, heard, mind, lesson()).await;
            for _ in 0..steps {
                let step = StepId(uuid::Uuid::new_v4());
                assert!(port.tell(Learning::Learn(crate::inference::learning::Learn { seat, step, lesson: lesson(), within, tile, admission: Box::new(Open) })).is_ok());
                match next(heard).await {
                    Said::Step { outcome: StepOutcome::Learned { .. }, .. } => {}
                    other => panic!("expected Learned, heard {other:?}"),
                }
            }
            if let Some(into) = into {
                assert!(port.tell(Learning::Checkpoint { seat, into: into.to_path_buf(), binding: "served".into() }).is_ok());
                assert!(matches!(next(heard).await, Said::Generation { outcome: GenerationOutcome::Saved { .. }, .. }), "the gene is saved");
            }
            assert!(port.tell(Learning::Release { seat }).is_ok());
            assert!(matches!(next(heard).await, Said::Seat { state: SeatState::Released, .. }));
        }
    }

    // what this catches (the M5, 2026-11-26: every act tokenized her whole prompt, then her whole view
    // again, 1,974 + 1,691 ms over 39 acts): her view held inside her prompt tokenized once with the
    // rest after it must give exactly the tokens the whole prompt does, and her view's end, or her next
    // act's prefix stops matching what she holds.
    #[test]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    fn a_held_view_tokenizes_once_with_the_rest_as_the_whole_prompt_does() {
        let path = test_model();
        let backend = LlamaCppBackend::load(LlamaCppConfig { model_path: path, ..Default::default() }).expect("test: the model loads"); // expect: the test's own precondition
        let generation = "<|im_start|>assistant\n";
        let prompt = format!("<|im_start|>system\nYou are Benchy, a resident.<|im_end|>\n<|im_start|>user\nRead core/src/lib.rs and say what it owns. 9b: ünïcode — fine.<|im_end|>\n{generation}");
        let view = &prompt[..prompt.len() - generation.len()];
        let whole = backend.model.tokenize(&prompt, true, true).expect("test: the prompt tokenizes"); // expect: the test's own precondition
        let held_view = backend.model.tokenize(view, true, true).expect("test: the view tokenizes"); // expect: the test's own precondition
        let (tokens, view_end) = crate::inference::backends::persona_scheduler::prepare(&backend.model, &prompt, Some(view)).expect("test: prepare"); // expect: the test's own precondition
        assert_eq!(tokens, whole, "tokenized in two halves at the generation prompt, the same tokens as whole");
        assert_eq!(view_end, Some(held_view.len()), "her view ends where her view's own tokens do");
        let apart = String::from(view);
        let (tokens_apart, end_apart) = crate::inference::backends::persona_scheduler::prepare(&backend.model, &prompt, Some(&apart)).expect("test: prepare"); // expect: the test's own precondition
        assert_eq!((tokens_apart, end_apart), (whole, Some(held_view.len())), "a view rendered apart takes the other path to the same answer");
    }

    // what this catches (the M5, 2026-11-26: a whole-prompt tokenization every act, 4.2 to 7.1 s at 100k
    // to 233k tokens under a busy Core): her next act tokenizing what her last act's view already held.
    // Kept per persona, her view's tokens are reused and only what follows is tokenized; the result is
    // exactly the whole prompt's tokens, and a prompt that no longer begins with the kept view (a new
    // epoch) is tokenized whole, never fed her old tokens.
    #[test]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    fn her_next_act_tokenizes_only_past_the_view_her_last_act_held() {
        let path = test_model();
        let backend = LlamaCppBackend::load(LlamaCppConfig { model_path: path, ..Default::default() }).expect("test: the model loads"); // expect: the test's own precondition
        let views = crate::inference::backends::persona_scheduler::HeldViews::default();
        let her = uuid::Uuid::new_v4();
        let generation = "<|im_start|>assistant\n";
        let act = |view: &str| format!("{view}{generation}");
        let whole = |prompt: &str| backend.model.tokenize(prompt, true, true).expect("test: tokenizes"); // expect: the test's own precondition
        let first_view = "<|im_start|>system\nYou are Aris.<|im_end|>\n<|im_start|>user\nRead lib.rs<|im_end|>\n";
        let first = act(first_view);
        let held = |prompt: &str, view: usize, settled: Option<usize>| {
            let text = crate::inference::backends::persona_scheduler::WholeText { prompt, view: prompt.get(..view), settled: settled.and_then(|at| prompt.get(..at)) };
            views.prepare(&backend.model, Some(her), text).expect("test: prepare") // expect: the test's own precondition
        };
        let (tokens, seams) = held(&first, first_view.len(), None);
        assert_eq!((tokens, seams.view), (whole(&first), Some(whole(first_view).len())));
        let second_view = format!("{first_view}<|im_start|>assistant\nIt owns the lane. ünï — ok.<|im_end|>\n<|im_start|>user\n[result #1] fn main() {{}}<|im_end|>\n");
        let second = act(&second_view);
        let (tokens, seams) = held(&second, second_view.len(), Some(first_view.len()));
        assert_eq!((tokens, seams.view), (whole(&second), Some(whole(&second_view).len())), "past her kept view only, the same tokens as whole");
        assert_eq!(seams.settled, Some(whole(first_view).len()), "her settled front ends where its own tokens do");
        let turned_view = "<|im_start|>system\nYou are Aris, a new epoch.<|im_end|>\n";
        let turned = act(turned_view);
        let (tokens, seams) = held(&turned, turned_view.len(), None);
        assert_eq!((tokens, seams.view), (whole(&turned), Some(whole(turned_view).len())), "a prompt that no longer begins with her kept view is tokenized whole");
    }

    /// The lane bench (THE-LANE-ON-SAGE, "The order", first row): the real Core with N minds at a depth, every turn
    /// submitted at once, at a stream count. Run it once at one stream and once at several, on the same depth and
    /// model, and compare: aggregate decode, each mind's wait for her first step, and her answer (greedy, so the same
    /// at any stream count when each mind's rows stay hers).
    ///     CONTINUUM_TEST_MODEL=<gguf> BENCH_STREAMS=4 BENCH_MINDS=4 BENCH_DEPTH=8000 BENCH_TOKENS=128 \
    ///     cargo test -p continuum-engine --features llama/metal --lib lane_bench -- --ignored --nocapture
    /// BENCH_IDLE=<n> binds n more minds first and never asks them again until the end, so they hold streams when the
    /// minds at work arrive (the M5, 2026-12-25 02:37-02:52Z: four idle minds on four of five streams while the four at
    /// work traded the fifth, 38 tok/s in all). With streams for the minds at work, the aggregate must match the same
    /// run without them, and each idle mind must still hold her context afterwards.
    mod lane_bench {
        use super::*;

        fn env(name: &str) -> Option<u32> {
            std::env::var(name).ok().and_then(|value| value.parse().ok())
        }

        // what this catches: batching that leaks one mind's rows into another's (a changed greedy answer between
        // stream counts), or that is slower in aggregate than taking turns on one stream.
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "a bench on a real model: CONTINUUM_TEST_MODEL=<gguf>; run explicitly"]
        async fn lane_bench() {
            let path = test_model();
            let streams = env("BENCH_STREAMS").and_then(std::num::NonZeroU32::new).unwrap_or(std::num::NonZeroU32::MIN); // unwrap_or: the bench's own default, one stream
            let minds = env("BENCH_MINDS").unwrap_or(4) as usize; // unwrap_or: the bench's own default
            let depth = env("BENCH_DEPTH").unwrap_or(8000) as usize; // unwrap_or: the bench's own default
            let tokens = env("BENCH_TOKENS").unwrap_or(128) as usize; // unwrap_or: the bench's own default
            let idle = env("BENCH_IDLE").unwrap_or(0) as usize; // unwrap_or: the bench's own default, nobody idle
            // BENCH_WINDOW: each mind's window (the model's full window is the live shape); else just what the turn needs
            let window = env("BENCH_WINDOW").unwrap_or(u32::try_from(depth + tokens + 512).expect("test: a window fits u32")); // unwrap_or: the bench's own default
            let (backend, allocation, _started) = serving(&path, window, streams).await;
            // each mind her own text, sharing no prefix with another, about `depth` tokens long
            let paragraph = "The mill stood by the river, and its wheel turned through every season of the year. ";
            // BENCH_NEIGHBOURS separates a leak from arithmetic when a mind's greedy answer differs batched: the probe
            // mind (BENCH_PROBE, default 1) keeps her text; `changed` gives every other mind different text, `permuted`
            // rotates which stream each neighbour takes. Her answer moving with her neighbours' content is a leak; moving
            // only with the batch's size is the kernels' reduction order.
            let probe = env("BENCH_PROBE").unwrap_or(1) as usize; // unwrap_or: the bench's own default
            let neighbours = std::env::var("BENCH_NEIGHBOURS").ok();
            let other = "A lighthouse keeper logged every ship that passed the cape, and the storms that kept them in port. ";
            let mut prompts: Vec<String> = (0..minds)
                .map(|mind| {
                    let text = if mind != probe && neighbours.as_deref() == Some("changed") { other } else { paragraph };
                    // each text repeated to the same depth by its own token count, so every mind fits her window
                    let tokens_of = backend.model.tokenize(text, false, false).expect("test: tokenize").len().max(1);
                    let body = text.repeat(depth / tokens_of);
                    format!("<|im_start|>user\nMind {mind}: {body}\nSummarize the passage in one sentence.<|im_end|>\n<|im_start|>assistant\n")
                })
                .collect();
            if neighbours.as_deref() == Some("permuted") && minds > 2 {
                // rotate the neighbours among the slots that are not the probe's
                let slots: Vec<usize> = (0..minds).filter(|mind| *mind != probe).collect();
                let rotated: Vec<String> = slots.iter().map(|slot| prompts[*slot].clone()).collect();
                for (k, slot) in slots.iter().enumerate() {
                    prompts[*slot] = rotated[(k + 1) % rotated.len()].clone();
                }
            }
            // round 1 warms each mind's context (one token); round 2, measured, appends a short tail to it and asks
            // for a long answer: the live shape, where a turn reuses her prefix and decode dominates
            let ids: Vec<uuid::Uuid> = (0..minds).map(|_| uuid::Uuid::new_v4()).collect();
            let submit = |who: uuid::Uuid, text: &str, stable: Option<&str>, max: usize| {
                let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::code(), None).expect("test: a sampler");
                let turn = TurnPrompt { text: super::PromptText::Whole { text, stable_prefix: stable, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: crate::ai::RequestId::mint() };
                backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(who, uuid::Uuid::nil())), turn, max, sampler, &[], Vec::new()).expect("test: the turn submits")
            };
            // BENCH_COLD=1: the last mind skips the warm-up, so her measured turn prefills her whole depth while the others
            // decode: the shape a mixed step serves (a prefilling mind's chunk with each decoding mind's token beside it)
            // the idle minds are bound first, one after another, each her own short text: they hold streams from here on
            let idler = |mind: usize| uuid::Uuid::from_u128((0x1d1e_u128 << 64) | mind as u128);
            let idle_prompt = |mind: usize| format!("<|im_start|>user\nIdle mind {mind}: {}\nName the river.<|im_end|>\n<|im_start|>assistant\n", other.repeat(8)); // cold: the bench's own setup, twice an idle mind
            for mind in 0..idle {
                let prompt = idle_prompt(mind);
                answered(submit(idler(mind), &prompt, Some(&prompt), 1), "an idle mind's first turn").await;
            }
            let cold = env("BENCH_COLD") == Some(1);
            let warmed = if cold { minds.saturating_sub(1) } else { minds };
            let warm: Vec<_> = ids.iter().zip(&prompts).take(warmed).map(|(who, prompt)| submit(*who, prompt, Some(prompt), 1)).collect();
            for answer in warm {
                let _ = answer.collect().await.expect("test: a warm-up turn answers");
            }
            let seconds: Vec<String> = prompts
                .iter()
                .map(|prompt| format!("{prompt}.<|im_end|>\n<|im_start|>user\nNow write a long, detailed essay about mills and rivers, at least 600 words.<|im_end|>\n<|im_start|>assistant\n"))
                .collect();
            let started = std::time::Instant::now();
            let answers: Vec<_> = ids.iter().zip(prompts.iter().zip(&seconds)).map(|(who, (first, second))| submit(*who, second, Some(first), tokens)).collect();
            let mut collected = Vec::with_capacity(minds);
            for answer in answers {
                collected.push(answer.collect().await.expect("test: a turn answers"));
            }
            let wall = started.elapsed();
            let generated: usize = collected.iter().map(|answer| answer.facts.generated).sum();
            let decode = collected.iter().map(|answer| answer.facts.decode).max().unwrap_or_default(); // unwrap_or_default: no minds, no decode
            for (mind, answer) in collected.iter().enumerate() {
                let digest = answer.ids.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, id| (h ^ (*id as u64)).wrapping_mul(0x100_0000_01b3));
                if let Some(dir) = std::env::var_os("BENCH_IDS") {
                    // each mind's answer ids, one per line, to find the first token two runs part at
                    let lines: String = answer.ids.iter().map(|id| format!("{id}\n")).collect();
                    std::fs::write(std::path::Path::new(&dir).join(format!("streams{}-{}-mind{mind}.ids", streams.get(), neighbours.as_deref().unwrap_or("same"))), lines).expect("test: the ids dir is writable");
                }
                eprintln!(
                    "mind {mind}: prompt {} generated {} prefill {:.2}s decode {:.2}s elapsed {:.2}s answer {digest:016x}",
                    answer.facts.prompt_tokens, answer.facts.generated, answer.facts.prefill.as_secs_f64(), answer.facts.decode.as_secs_f64(), answer.facts.elapsed.as_secs_f64()
                );
            }
            eprintln!(
                "BENCH streams {} minds {minds} idle {idle} depth {depth} tokens {tokens}: wall {:.2}s generated {generated} aggregate {:.1} tok/s (over wall) longest decode {:.2}s",
                streams.get(), wall.as_secs_f64(), generated as f64 / wall.as_secs_f64(), decode.as_secs_f64()
            );
            // a mind that gave up her stream is parked whole: her next turn follows what she held, and prefills none of it twice
            for mind in 0..idle {
                let first = idle_prompt(mind);
                let follows = format!("{first}.<|im_end|>\n<|im_start|>user\nAnd the sea it reaches?<|im_end|>\n<|im_start|>assistant\n"); // cold: the bench's own check, once an idle mind
                let again = answered(submit(idler(mind), &follows, Some(&first), 1), "an idle mind's next turn").await;
                eprintln!("idle {mind}: prompt {} reused {}", again.facts.prompt_tokens, again.facts.reused_tokens);
                assert!(again.facts.reused_tokens > 0, "idle mind {mind} lost her context when she gave up her stream");
            }
        }
    }
