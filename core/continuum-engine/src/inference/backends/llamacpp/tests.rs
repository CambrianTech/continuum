#![cfg(test)]
    use super::*;
    mod a_mind_sees;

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
        short_beside_long(continuum_sage::component::Urgency::Want).await;
    }

    // what this catches (the M5 and the 5090, 2026-12-25: Content one-offs waited 230-604 s for the Core while residents
    // at Want waited 1.3-1.8 s, and one past its first token went 63-79 s between tokens): a background turn stepped
    // only when no mind's act is ready. On one stream, beside a resident's long answer at Want, a short turn at Content
    // is paid the background class's share of the Core and finishes while the long one still decodes.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "runs on real weights (test_model); run explicitly"]
    async fn a_short_background_turn_never_waits_out_a_residents_long_one() {
        short_beside_long(continuum_sage::component::Urgency::Content).await;
    }

    /// A long answer at Want is decoding on the one stream when a short turn arrives at `urgency`: the short one
    /// finishes first.
    async fn short_beside_long(urgency: continuum_sage::component::Urgency) {
        let path = test_model();
        let (backend, allocation, _started) = serving(&path, 2048, std::num::NonZeroU32::MIN).await;
        let turn = |asks: Asks| {
            let Asks { text, tokens, urgency } = asks;
            let sampler = backend.turn_sampler(None, &crate::inference::backends::SamplingConfig::chat(), None).expect("test: a sampler"); // expect: the test's own precondition
            let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency, request: continuum_types::ai::types::RequestId::mint() };
            { let her = uuid::Uuid::new_v4(); backend.submit_for_persona(allocation, crate::inference::backends::persona_scheduler::TurnStream::Resident(continuum_base::mind_room::Stream::of(her, uuid::Uuid::nil())), prompt, tokens, sampler, &[], Vec::new()).expect("test: the turn submits") } // expect: the test's own precondition
        };
        let mut long = turn(Asks { text: "<|im_start|>user\nWrite a long story about a lighthouse keeper, in detail.<|im_end|>\n<|im_start|>assistant\n", tokens: 256, urgency: continuum_sage::component::Urgency::Want });
        long.until_first_token().await; // her turn is running: the next turn arrives while she decodes
        let short = turn(Asks { text: "<|im_start|>user\nSay hi.<|im_end|>\n<|im_start|>assistant\n", tokens: 8, urgency });
        // the order the two completion events arrive in, never a stopwatch
        let finished = std::sync::atomic::AtomicU8::new(0);
        let rank = || finished.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (long, short) = tokio::join!(async { (answered(long, "the long turn").await, rank()) }, async { (answered(short, "the short turn").await, rank()) });
        let ((long_answer, long_rank), (short_answer, short_rank)) = (long, short);
        eprintln!("long: {} tokens in {:?} (engine); short: {} tokens in {:?} (engine); finished first: {}", long_answer.facts.generated, long_answer.facts.elapsed, short_answer.facts.generated, short_answer.facts.elapsed, if short_rank < long_rank { "short" } else { "long" });
        assert!(short_rank < long_rank, "the short turn finished while the long one still decoded");
    }

    /// What a test's turn asks: its prompt, how many tokens it may answer in, and how urgent it is.
    struct Asks {
        text: &'static str,
        tokens: usize,
        urgency: continuum_sage::component::Urgency,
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
            let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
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
            let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text: CHANGED, stable_prefix: None, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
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
            let prompt = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text: &text, stable_prefix: Some(view), settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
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
    mod learn_port;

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
                let turn = TurnPrompt { privacy: crate::inference::kept_turns::Privacy::Private, text: super::PromptText::Whole { text, stable_prefix: stable, settled_prefix: None }, urgency: continuum_sage::component::Urgency::Want, request: continuum_types::ai::types::RequestId::mint() };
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
