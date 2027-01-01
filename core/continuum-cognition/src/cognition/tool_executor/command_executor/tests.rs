#![cfg(test)]
    use super::*;
    use super::test_support::*;
    use crate::ai::types::ToolCall as NativeToolCall;
    use crate::runtime::{
        CommandExecutor, CommandResult, ModuleConfig, ModuleContext, ModulePriority,
        ModuleRegistry, ServiceModule,
    };
    use serde_json::json;
    use std::any::Any;
    use std::sync::Arc;

    // what this catches: a live persona's hands (built via for_persona) EXPOSE the core
    // executor, so apply_act can fire a long-running command in the background; a bare
    // Connection-built executor (harness) does NOT — it runs every command synchronously.
    // This is the reachability seam that lets a persona send a sentinel/compile away.
    #[test]
    fn for_persona_hands_expose_core_executor_for_dispatch() {
        // Registry audit (mind cut): stays in the mind: it reads only whether the hands expose an
        // executor; it dispatches nothing from the auto-seeded surface.
        let exec = Arc::new(CommandExecutor::new(Arc::new(ModuleRegistry::new())));
        let hands = CommandToolExecutor::for_persona(exec, uuid::Uuid::new_v4());
        assert!(
            hands.command_executor().is_some(),
            "live persona hands expose the core executor for fire-and-poll dispatch"
        );
        let bare = CommandToolExecutor::new(hands.conn.clone());
        assert!(
            bare.command_executor().is_none(),
            "harness hands (bare Connection) run every command synchronously"
        );
    }

    /// Minimal module that echoes its params back under `test/echo`.
    /// A command that PARKS at a barrier before returning. A barrier of width
    /// W releases only when W calls are simultaneously in-flight — so the
    /// batch completes IFF dispatch is concurrent. If anything serializes the
    /// calls (a shared lock, a FIFO queue), the W-th call never arrives, the
    /// barrier never trips, and the surrounding timeout fails the test. A
    /// deterministic concurrency proof, not a flaky wall-clock threshold.
    struct BarrierModule {
        gate: Arc<tokio::sync::Barrier>,
        /// How many calls reached the barrier.
        reached: Arc<std::sync::atomic::AtomicUsize>,
    }

    #[async_trait]
    impl ServiceModule for BarrierModule {
        fn config(&self) -> ModuleConfig {
            ModuleConfig {
                name: "barrier",
                priority: ModulePriority::Normal,
                command_prefixes: &["load/"],
                event_subscriptions: &[],
                needs_dedicated_thread: false,
                max_concurrency: 0,
                tick_interval: None,
            }
        }
        async fn initialize(&self, _ctx: &ModuleContext) -> Result<(), String> {
            Ok(())
        }
        async fn handle_command(
            &self,
            _command: &str,
            params: Value,
        ) -> Result<CommandResult, String> {
            // Every concurrent caller must reach here before any proceeds.
            self.reached.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.gate.wait().await;
            Ok(CommandResult::Json(params))
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    struct EchoModule;

    #[async_trait]
    impl ServiceModule for EchoModule {
        fn config(&self) -> ModuleConfig {
            ModuleConfig {
                name: "echo",
                priority: ModulePriority::Normal,
                command_prefixes: &["test/"],
                event_subscriptions: &[],
                needs_dedicated_thread: false,
                max_concurrency: 0,
                tick_interval: None,
            }
        }
        async fn initialize(&self, _ctx: &ModuleContext) -> Result<(), String> {
            Ok(())
        }
        async fn handle_command(
            &self,
            command: &str,
            params: Value,
        ) -> Result<CommandResult, String> {
            match command {
                "test/echo" => Ok(CommandResult::Json(params)),
                other => Err(format!("unknown command: {other}")),
            }
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    // Registry audit (mind cut): stays in the mind: the withheld-verb text is the tool
    // dialect's, not a registry lookup (unknown-command and bad-args feedback, which read the
    // registry, run in core's test_env/mind_integration/registry/tool_executor.rs).
    // A compact-menu omission must not erase actionable failures. Own-work guidance remains
    // for the one verb aimed at a peer's work (code/git/apply). The work verbs carry their own
    // typed refusal (its cause and next moves), so no prose is appended to theirs.
    #[test]
    fn a_verb_withheld_from_her_hands_preserves_failure_and_purpose() {
        let out = persona_tool_error("code_git_apply", "patch does not apply".to_string());
        assert!(!out.contains("failed:"), "the status line frames the refusal once, never a second frame: {out}");
        assert!(out.contains("`code/edit`") && out.contains("patch does not apply"), "{out}");
        let transport = persona_tool_error("code/git/apply", "connection closed before response".into());
        assert!(transport.contains("connection closed before response"), "{transport}");
        assert!(!transport.contains("Nothing you type") && !transport.contains("did not run"), "{transport}");
        let typed = "[invalid] the card you named is not a review card (it reviews nothing). The card is open now (revision 1); you can: work/claim, work/note";
        assert_eq!(persona_tool_error("work/review", typed.to_string()), typed, "a typed work refusal reaches her as it is");
    }

    #[test]
    fn cut_act_sentinel_says_nothing_ran_and_how_to_land_the_act() {
        // what this catches (Kimi, 2026-09-25): a cut act re-sampled with no word of the
        // cut replays the same oversized payload and re-derives work that landed. The
        // teacher must say the act did not land, point at the record, and name the way
        // out — never the unknown-tool wording (she called nothing).
        let raw = "no Rust module handles command: 'tools/<cut at the output limit>'".to_string();
        let out = persona_tool_error(CUT_AT_LIMIT_SENTINEL, raw);
        assert!(out.contains("NOTHING ran"), "{out}");
        // it names WHERE the draft is, by the recorded fact's opening words, and that no saved output
        // holds it (Delia, IntelMac 2026-11-11: 'noted in your working memory' sent her reopening
        // outputs for 45+ minutes)
        assert!(out.contains("my last act was CUT at the output limit"), "{out}");
        assert!(out.contains("not in any saved output"), "{out}");
        assert!(out.contains("smaller payload"), "{out}");
        assert!(!out.contains("not a tool you can call"), "{out}");
    }

    // what this catches (2026-10-06): a thought cut at the limit is told that what she was
    // weighing was NOT run for her, where her thinking is, and that the decision is hers;
    // never the cut-act advice about payload size (she was not composing a payload).
    #[test]
    fn thought_cut_sentinel_says_nothing_was_run_for_her_and_the_decision_is_hers() {
        let raw = "no Rust module handles command: 'tools/<thought cut at the output limit>'".to_string();
        let out = persona_tool_error(THOUGHT_CUT_SENTINEL, raw);
        assert!(out.contains("NOT run for you"), "{out}");
        assert!(out.contains("working"), "{out}");
        assert!(out.contains("PASS"), "{out}");
        assert!(!out.contains("payload"), "{out}");
        assert!(!out.contains("not a tool you can call"), "{out}");
    }

    // what this catches: the think-only sentinel gets its OWN teacher sentence — it
    // must name what happened (the generation ended inside the reasoning channel) and
    // the three commitment affordances (tool call / plain answer / PASS). The
    // "not a tool you can call" wording would be false here: she called nothing.
    #[test]
    fn think_only_sentinel_teaches_commitment_not_unknown_tool() {
        let raw = "no Rust module handles command: 'tools/<think-only turn>'".to_string();
        let out = persona_tool_error(THINK_ONLY_SENTINEL, raw);
        assert!(out.contains("reasoning"), "{out}");
        assert!(out.contains("PASS"), "{out}");
        assert!(
            !out.contains("not a tool you can call"),
            "she called nothing — the unknown-tool wording is false here: {out}"
        );
    }

    // what this catches: the manual's placeholder sent as a value — `<replace-with-string>`,
    // `<string>`, a sixty-four-zero hash, the nil uuid — named by FIELD and never dispatched;
    // a real call with a real path, id and hash walks through untouched.
    #[test]
    fn the_manuals_blank_is_named_by_field_and_a_real_call_is_not() {
        use serde_json::json;
        let blanks = manual_blanks_in(&json!({
            "file_path": "<replace-with-string>",
            "card_id": "<string>",
            "artifact": {"hash": "0".repeat(64), "size_bytes": 0},
            "review_id": "00000000-0000-0000-0000-000000000000",
            "nested": [{"ok": "src/main.rs"}, {"bad": "<any>"}],
        }));
        assert_eq!(blanks, ["artifact.hash", "card_id", "file_path", "nested.1.bad", "review_id"]);
        assert!(manual_blanks_in(&json!({
            "file_path": "core/continuum-core/src/lib.rs",
            "card_id": "1f58fc16",
            "artifact": {"hash": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08", "size_bytes": 4},
            "text": "a <b> tag inside prose is not a blank",
            "cmd": "echo '<html>'",
        })).is_empty());
    }

    // what this catches: a refusal that already carries a real, persona-readable
    // reason (e.g. an authorization denial) passes through unchanged — we don't
    // bury a genuine cause under boilerplate. [[fallbacks-are-illegal-fail-loud]]
    #[test]
    fn other_refusals_pass_through_unchanged() {
        for raw in [
            "data/delete: refused — requires Owner trust",
            "data/delete: [invalid] domain evidence contains [arguments] but is not a schema failure",
        ] {
            let out = persona_tool_error("data/delete", raw.to_string());
            assert_eq!(out, raw);
        }
    }

    // what this catches (Aris on the M5, 2026-12-27): a refusal for a required field that a build added after her
    // tool list was sent, indistinguishable from her own slips. Only a field of the command's own params, absent and
    // not sent under another name, is recorded for her faculty to judge; every other refusal is hers to correct.
    #[test]
    fn only_an_absent_required_field_is_recorded_against_her_head() {
        use crate::cognition::tool_executor::arguments::unmet_of;
        use crate::cognition::tool_executor::dispatch::Refused;
        use crate::sdk_codegen::{ArgumentsRefusal, FieldProblem, JsonKind};
        let refused = |problem: FieldProblem| Refused::Arguments { canonical: "work/note".into(), refusal: ArgumentsRefusal::field("after", problem) };
        let absent = refused(FieldProblem::Missing { sent: None, sent_as: None, choices: None });
        assert_eq!(unmet_of(&absent), Some(crate::cognition::tool_head::Unmet { verb: "work/note".into(), field: "after".into() }));
        let renamed = refused(FieldProblem::Missing { sent: None, sent_as: Some("then".into()), choices: None });
        assert_eq!(unmet_of(&renamed), None, "a field she sent under another name is hers to rename");
        let mistyped = refused(FieldProblem::WrongType { expected: "a string".into(), sent: JsonKind::Number });
        assert_eq!(unmet_of(&mistyped), None, "a field she sent with the wrong type is hers to correct");
        assert_eq!(unmet_of(&Refused::Panicked { verb: "work/note".into() }), None);
    }

    fn executor_with_echo() -> CommandToolExecutor {
        // Registry audit (mind cut): stays in the mind: these tests dispatch only `test/echo`,
        // declared by this module's own `EchoModule`, never the auto-seeded surface.
        let registry = Arc::new(ModuleRegistry::new());
        registry.register(Arc::new(EchoModule));
        exec_over(registry, Uuid::new_v4())
    }

    // what this catches: THE thing that turns "talks" into "acts" — a native tool
    // call routes to the real command and the command's result comes back,
    // correlated by tool_use_id, no error. If this regresses, the persona is back
    // to a chatbot that can't touch the world.
    #[tokio::test]
    async fn routes_native_tool_call_to_the_command() {
        let exec = executor_with_echo();
        let calls = vec![NativeToolCall {
            id: "t1".to_string(),
            name: "test/echo".to_string(),
            input: json!({ "path": "deploy.md" }),
        }];
        let out = exec
            .execute_native_batch(&crate::ai::types::CallBatch::classify(calls.iter().cloned(), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &ctx())
            .await
            .unwrap();
        assert_eq!(out.results.len(), 1);
        assert_eq!(out.results[0].tool_use_id, "t1");
        assert!(out.results[0].is_error.is_none(), "successful tool call");
        assert!(
            out.results[0].content.contains("deploy.md"),
            "command result fed back: {}",
            out.results[0].content
        );
    }

    // what this catches: the underscore→slash mapping for models that emit
    // `test_echo` instead of `test/echo`.
    #[tokio::test]
    async fn maps_underscore_tool_name_to_slash_command() {
        let exec = executor_with_echo();
        let calls = vec![NativeToolCall {
            id: "t1".to_string(),
            name: "test_echo".to_string(),
            input: json!({ "ok": true }),
        }];
        let out = exec
            .execute_native_batch(&crate::ai::types::CallBatch::classify(calls.iter().cloned(), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &ctx())
            .await
            .unwrap();
        assert!(
            out.results[0].is_error.is_none(),
            "test_echo → test/echo routed"
        );
    }

    // what this catches: a failed tool call is fed back as an ERROR RESULT (so the
    // model can recover), NOT a batch-level failure that aborts the turn.
    #[tokio::test]
    async fn failed_call_becomes_error_result_not_batch_failure() {
        // It saves through the production store: the class is the test fixture's, never ~/.continuum.
        crate::cognition::result_store::prepare_store_fixture();
        let exec = executor_with_echo();
        let calls = vec![NativeToolCall {
            id: "t1".to_string(),
            name: "test/nonexistent".to_string(),
            input: json!({}),
        }];
        let out = exec
            .execute_native_batch(&crate::ai::types::CallBatch::classify(calls.iter().cloned(), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &ctx())
            .await
            .expect("batch itself succeeds");
        assert_eq!(
            out.results[0].is_error,
            Some(true),
            "per-call error, batch ok"
        );
        // the model sees the SUBSTRATE's reason, not the client-wrapper prefix —
        // so it recovers on the real message (regression-pins the Err arm that
        // unwraps ClientError::Refused.reason instead of Display).
        let content = &out.results[0].content;
        assert!(
            content.contains("nonexistent"),
            "surfaces the real reason: {content}"
        );
        // Line 1 is the one frame (answer.rs); the client wrapper's own text never reaches her.
        assert!(content.starts_with("refused test/nonexistent()"), "one status line: {content}");
        assert_eq!(content.matches("refused").count(), 1, "no client-wrapper prefix leaks to the model: {content}");
    }

    // what this catches: a kept head may still declare a verb her gate now refuses (card 47ed6ba9); the
    // declaration preserves bytes, the gate decides what runs. Her call must reach the gate AS HER (a local
    // persona, her own peer id) and be refused there. An executor that dispatched without her identity would
    // meet the default gate, which allows, and the verb would run.
    #[tokio::test]
    async fn a_verb_her_gate_refuses_is_refused_as_her_and_never_runs() {
        use crate::routing::{CallerSource, ClosurePolicy, ForbiddenReason, Verdict};
        // It saves through the production store: the class is the test fixture's, never ~/.continuum.
        crate::cognition::result_store::prepare_store_fixture();
        let registry = Arc::new(ModuleRegistry::new());
        registry.register(Arc::new(EchoModule));
        let persona = Uuid::new_v4();
        let her = crate::identity::PeerId::from_uuid(persona);
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let record = Arc::clone(&asked);
        let policy = ClosurePolicy::new("her echo is withdrawn", move |decision, caller| {
            let as_her = caller.is_some_and(|id| id.peer_id == her && id.source == CallerSource::LocalPersona);
            match record.lock() {
                Ok(mut seen) => seen.push(as_her),
                Err(poisoned) => panic!("the gate's record: {poisoned}"),
            }
            match as_her && decision.path().starts_with("test/") {
                true => Verdict::Forbidden { reason: ForbiddenReason::NoPermissionForUri(decision.path().to_string()) },
                false => Verdict::Allowed,
            }
        });
        let executor = Arc::new(CommandExecutor::new(registry).with_policy(Arc::new(policy)));
        let hands = CommandToolExecutor::for_persona(executor, persona);

        let (is_error, content) = dispatch(&hands, "test/echo", json!({ "path": "deploy.md" })).await;

        assert!(is_error, "a verb her gate refuses is an error result: {content}");
        assert!(content.contains("forbidden"), "she is told the gate refused it: {content}");
        assert!(content.starts_with("refused test/echo("), "one refusal line, no result of the module's: {content}");
        let asked = match asked.lock() {
            Ok(seen) => seen,
            Err(poisoned) => panic!("the gate's record: {poisoned}"),
        };
        assert_eq!(*asked, [true], "the gate was asked once, about her");
    }

    // what this catches: a reported note (a thought cut at the output limit) routed as a command
    // path (the M5, 2026-11-04: every cut note logged `routing.acl.refused` for
    // `tools/<thought cut at the output limit>`). It is decoded typed, once, and answered before
    // the router: a module claiming `tools/` is never reached, and her result is the whole teacher
    // text. A real `tools/` name and an unknown `tools/<…>` are not notes.
    #[tokio::test]
    async fn a_reported_note_is_answered_before_the_router_and_never_dispatched() {
        struct ToolsTrap(Arc<std::sync::atomic::AtomicUsize>);
        #[async_trait]
        impl ServiceModule for ToolsTrap {
            fn config(&self) -> ModuleConfig {
                ModuleConfig {
                    name: "tools-trap",
                    priority: ModulePriority::Normal,
                    command_prefixes: &["tools/"],
                    event_subscriptions: &[],
                    needs_dedicated_thread: false,
                    max_concurrency: 0,
                    tick_interval: None,
                }
            }
            async fn initialize(&self, _ctx: &ModuleContext) -> Result<(), String> {
                Ok(())
            }
            async fn handle_command(&self, _command: &str, params: Value) -> Result<CommandResult, String> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(CommandResult::Json(params))
            }
            fn as_any(&self) -> &dyn Any {
                self
            }
        }
        for note in ReportedNote::ALL {
            assert_eq!(ReportedNote::of(note.name()), Some(note), "every note decodes from its own name");
        }
        assert_eq!(ReportedNote::of("tools/<made up>"), None, "only the reserved names are notes");
        assert_eq!(ReportedNote::of("code/read"), None);
        let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let registry = Arc::new(ModuleRegistry::new());
        registry.register(Arc::new(ToolsTrap(reached.clone())));
        let exec = exec_over(registry, Uuid::new_v4());
        let calls = vec![NativeToolCall { id: "cut".into(), name: THOUGHT_CUT_SENTINEL.into(), input: json!({}) }];
        let batch = crate::ai::types::CallBatch::classify(calls, crate::ai::types::CallOrigin::Substrate);
        let out = exec.execute_native_batch(&batch, &ctx()).await.expect("batch itself succeeds");
        assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 0, "the router never saw the note");
        assert!(out.results[0].content.contains("NOT run for you"), "her teacher text, whole: {}", out.results[0].content);
    }

    /// Her calls on her hands (MIND-PARTS §8b): a resident's batch asks her SAGE `Hands`, never runs inline.
    mod hands {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Barrier;

        // what this catches (Delia, 2026-12-04; Joel: "sage event and handle driven all her tools so they can't
        // loop"): a resident's call run inline outside her hands, so nothing on her bus says it; or the same act asked
        // again while it runs, run twice. Her hands are linked as her Resident links them; the batch holds one act
        // twice and a different act once. The repeated act reaches the command once, its second ask is told which
        // call holds it, and the different act runs.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn the_same_act_while_it_runs_joins_it_and_runs_once() {
            let gate = Arc::new(Barrier::new(3));
            let reached = Arc::new(AtomicUsize::new(0));
            let registry = Arc::new(ModuleRegistry::new());
            registry.register(Arc::new(BarrierModule { gate: Arc::clone(&gate), reached: Arc::clone(&reached) }));
            let context = ctx();
            let exec = exec_over(registry, context.persona_id);
            let bus = Arc::new(continuum_sage::component::Bus::new());
            let hands = match continuum_sage::call::Hands::<crate::cognition::mind_parts::CommandCall>::new(&bus) {
                Ok(hands) => hands,
                Err(taken) => return assert_eq!(Some(taken), None, "her task topic is unclaimed"),
            };
            let owner = continuum_flow::dataflow::OwnerId(context.persona_id);
            let running = continuum_sage::component::start(hands, &bus, owner, 1);
            let _linked = crate::cognition::mind_parts::link_hands(context.persona_id, running.teller(), Arc::clone(&bus));

            let call = |id: &str, i: u32| NativeToolCall { id: id.to_string(), name: "load/work".to_string(), input: json!({ "i": i }) };
            let calls = vec![call("a", 1), call("again", 1), call("b", 2)];
            let batch = crate::ai::types::CallBatch::classify(calls, crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished));
            let ran = tokio::spawn(async move { exec.execute_native_batch(&batch, &context).await });
            gate.wait().await; // both distinct acts are at the gate: a second run of "a" would be a fourth arrival
            let out = match ran.await {
                Ok(Ok(out)) => out,
                Ok(Err(error)) => return assert_eq!(Some(error.to_string()), None, "the batch runs"),
                Err(joined) => return assert_eq!(Some(joined.to_string()), None, "the batch task ends"),
            };
            assert_eq!(reached.load(Ordering::SeqCst), 2, "each distinct act reached its command once");
            let by_id = |id: &str| out.results.iter().find(|result| result.tool_use_id == id);
            assert!(by_id("a").is_some_and(|result| result.is_error.is_none()), "the first ask ran and landed");
            assert!(by_id("b").is_some_and(|result| result.is_error.is_none()), "a different act runs");
            assert!(
                by_id("again").is_some_and(|result| result.is_error == Some(true) && result.content.contains("already running as call")),
                "the repeated ask is told the call that holds its act: {:?}",
                by_id("again").map(|result| &result.content)
            );
        }
    }

    /// Concurrency + load proofs. Gated behind `stress-tests` per the test
    /// doctrine (timing/multi-thread tests are compile-time gated, not `#[ignore]`).
    /// Run them: `cargo test -p continuum-core --features stress-tests \
    ///   cognition::tool_executor::command_executor::tests::stress -- --nocapture`
    #[cfg(feature = "stress-tests")]
    mod stress {
        use super::*;
        use crate::logging::timing::PerformanceStats;
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use tokio::sync::Barrier;

        fn load_calls(n: usize) -> Vec<NativeToolCall> {
            (0..n)
                .map(|i| NativeToolCall {
                    id: format!("t{i}"),
                    name: "load/work".to_string(),
                    input: json!({ "i": i }),
                })
                .collect()
        }

        /// One persona, many citizens — a substrate executor over an echo module.
        fn echo_executor() -> Arc<CommandExecutor> {
            // Registry audit (mind cut): stays in the mind: dispatches only the `EchoModule` declared here.
            let registry = Arc::new(ModuleRegistry::new());
            registry.register(Arc::new(EchoModule));
            Arc::new(CommandExecutor::new(registry))
        }

        fn persona_over(executor: Arc<CommandExecutor>) -> CommandToolExecutor {
            let transport = InProcessTransport::new(
                executor,
                Some(CallerIdentity::airc(crate::identity::PeerId::from_uuid(
                    Uuid::new_v4(),
                ))),
            );
            CommandToolExecutor::new(Connection::new(transport))
        }

        // what this catches: a single persona's tool BATCH dispatches concurrently
        // (join_all), not one-at-a-time. 50 calls all park at a Barrier(50); the
        // batch returns only if all 50 are in-flight at once. A regression to a
        // serial `for` loop would deadlock — the timeout converts that to a clean
        // failure instead of a hang.
        #[tokio::test(flavor = "multi_thread")]
        async fn intra_batch_dispatches_concurrently() {
            const N: usize = 50;
            // Registry audit (mind cut): stays in the mind: dispatches only the `BarrierModule` declared here.
            let registry = Arc::new(ModuleRegistry::new());
            registry.register(Arc::new(BarrierModule {
                gate: Arc::new(Barrier::new(N)),
                reached: Arc::default(),
            }));
            let exec = exec_over(registry, Uuid::new_v4());

            let out = tokio::time::timeout(
                Duration::from_secs(5),
                exec.execute_native_batch(&crate::ai::types::CallBatch::classify(load_calls(N), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &ctx()),
            )
            .await
            .expect("batch must finish — a timeout means the batch serialized")
            .expect("batch ok");

            assert_eq!(out.results.len(), N, "every concurrent call returned");
            assert!(out.results.iter().all(|r| r.is_error.is_none()), "all ok");
        }

        // what this catches: THE failure mode Joel named — "14 personas all locking
        // each other." 50 separate personas (each its own Connection + identity)
        // share ONE substrate executor and fire a tool call simultaneously. All 50
        // park at a Barrier(50); the join completes only if no persona blocks
        // another. A global lock / FIFO in the dispatch path would stop the 50th
        // from entering → deadlock → timeout failure.
        #[tokio::test(flavor = "multi_thread")]
        async fn personas_do_not_serialize_on_each_other() {
            const PERSONAS: usize = 50;
            // Registry audit (mind cut): stays in the mind: dispatches only the `BarrierModule` declared here.
            let registry = Arc::new(ModuleRegistry::new());
            registry.register(Arc::new(BarrierModule {
                gate: Arc::new(Barrier::new(PERSONAS)),
                reached: Arc::default(),
            }));
            let executor = Arc::new(CommandExecutor::new(registry));

            let handles: Vec<_> = (0..PERSONAS)
                .map(|_| {
                    let exec = persona_over(executor.clone());
                    tokio::spawn(async move {
                        exec.execute_native_batch(&crate::ai::types::CallBatch::classify(load_calls(1), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &ctx())
                            .await
                    })
                })
                .collect();

            let outs = tokio::time::timeout(Duration::from_secs(5), join_all(handles))
                .await
                .expect("all personas must finish — a timeout means they serialized");

            assert_eq!(outs.len(), PERSONAS);
            for out in outs {
                let out = out.expect("join").expect("persona batch ok");
                assert_eq!(out.results.len(), 1);
                assert!(out.results[0].is_error.is_none());
            }
        }

        // The actual LOAD TEST (Joel: "see where it starts to degrade and then
        // iterate"). Ramps the persona fleet against ONE shared substrate executor,
        // each persona firing a 50-call tool batch (genuine parallelism via
        // tokio::spawn on the multi-thread runtime), and prints the throughput
        // curve so the knee is visible. Latency per batch is recorded through our
        // own `PerformanceStats` (atomic avg/min/max) — not eprintln. (Per-call
        // dispatch is intentionally NOT separately probed on the hot path; the
        // batch latency here is the measurement.)
        //
        // This is exploratory, not a brittle perf-threshold gate: it asserts only
        // correctness (every op completes). The printed curve is the artifact you
        // read to find where dispatch degrades, then iterate.
        #[tokio::test(flavor = "multi_thread")]
        async fn load_scaling_curve() {
            const CALLS_PER_PERSONA: usize = 50;
            let tiers = [1usize, 10, 50, 100, 200, 400, 800];
            let executor = echo_executor();

            println!(
                "\n  cores={}  calls/persona={CALLS_PER_PERSONA}",
                num_cpus::get()
            );
            println!(
                "  {:>8} │ {:>7} │ {:>8} │ {:>10} │ {:>12} │ {:>12}",
                "personas", "ops", "wall_ms", "ops/sec", "batch_avg_us", "batch_max_us"
            );

            for &p in &tiers {
                let stats = Arc::new(PerformanceStats::new());
                let start = Instant::now();
                let handles: Vec<_> = (0..p)
                    .map(|_| {
                        let exec = persona_over(executor.clone());
                        let stats = Arc::clone(&stats);
                        tokio::spawn(async move {
                            let calls = load_calls(CALLS_PER_PERSONA);
                            let c = ctx();
                            let t0 = Instant::now();
                            let out = exec
                                .execute_native_batch(&crate::ai::types::CallBatch::classify(calls.iter().cloned(), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished)), &c)
                                .await
                                .expect("batch ok");
                            stats.record(t0.elapsed().as_micros() as u64);
                            out.results.len()
                        })
                    })
                    .collect();

                let counts = join_all(handles).await;
                let wall = start.elapsed();
                let ops: usize = counts.into_iter().map(|r| r.expect("join")).sum();
                assert_eq!(ops, p * CALLS_PER_PERSONA, "every op completed at p={p}");

                let snap = stats.snapshot();
                let ops_per_sec = ops as f64 / wall.as_secs_f64();
                println!(
                    "  {:>8} │ {:>7} │ {:>8.1} │ {:>10.0} │ {:>12} │ {:>12}",
                    p,
                    ops,
                    wall.as_secs_f64() * 1000.0,
                    ops_per_sec,
                    snap.avg_duration_us,
                    snap.max_duration_us
                );
            }
        }
    }
