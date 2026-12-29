#![cfg(test)]
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    fn service() -> DatasetService {
        // datasets_root is only used when a call omits outputDir; every test below
        // passes outputDir explicitly, so a temp root is a safe default.
        DatasetService::new(std::env::temp_dir().join("continuum-dataset-tests"))
    }

    fn create_test_csv(dir: &Path, filename: &str, content: &str) -> PathBuf {
        let path = dir.join(filename);
        let mut file = std::fs::File::create(&path).unwrap();
        file.write_all(content.as_bytes()).unwrap();
        path
    }

    // what this catches: a generic CSV imports to a split JSONL dataset + manifest
    // via the typed ImportCsvParams (the value the command returns is the manifest
    // JSON directly, no CommandResult wrapper).
    #[test]
    fn import_csv_basic() {
        let tmp = TempDir::new().unwrap();
        let csv_path = create_test_csv(
            tmp.path(),
            "test.csv",
            "input,output\nWhat is 2+2?,4\nCapital of France?,Paris\n",
        );
        let output_dir = tmp.path().join("out");

        let v = service()
            .import_csv(&ImportCsvParams {
                csv_path: csv_path.to_str().unwrap().to_string(),
                output_dir: Some(output_dir.to_str().unwrap().to_string()),
                name: "test-dataset".to_string(),
                split_ratio: 0.5,
                user_column: default_user_column(),
                assistant_column: default_assistant_column(),
            })
            .unwrap();

        assert_eq!(v.name, "test-dataset");
        assert_eq!(v.total_examples, 2);
        assert_eq!(v.train_examples, 1);
        assert_eq!(v.eval_examples, 1);

        // Files land under <root>/<name>/, never flat at the root — a second
        // import must not clobber the first, and dataset/list only scans subdirs.
        let ds_dir = output_dir.join("test-dataset");
        assert!(ds_dir.join("train.jsonl").exists());
        assert!(ds_dir.join("eval.jsonl").exists());
        assert!(ds_dir.join("manifest.json").exists());
    }

    // what this catches: the LIVE rooms→training bridge AND the L1 axis contract —
    // a prompt-capture (system + burst + response) becomes a clean {messages} SFT
    // pair tagged with its `skillAxis`. A prose answer → `"domain"`; a turn that
    // ACTED (tool call, either JSON-in-prompt OR a structured `response.toolCalls`
    // array) is KEPT and tagged `"operational"` — NOT dropped. Regression here =
    // either the live cognition turns stop reaching the trainer, or (the L1 bug we
    // fixed) the operational self-verify signal gets blanket-dropped so the genome
    // loop can never learn the "run the test, don't just narrate" habit. Garbage
    // (empty response, system-only) is still structurally dropped.
    #[test]
    fn capture_to_example_tags_skill_axis_and_keeps_acting_turns() {
        // A prose turn: system + a room burst + a spoken reply → one SFT pair on
        // the `domain` axis.
        use crate::ai::types::{ChatMessage, TextGenerationRequest};
        let turn = |user: &str| TextGenerationRequest {
            system_prompt: Some("You are Asha.".into()),
            messages: if user.is_empty() { Vec::new() } else { vec![ChatMessage::text("user", user)] },
            ..TextGenerationRequest::mint(Vec::new())
        };
        let good = capture_reply("It's in core/continuum-core/src/commands/help.rs.");
        let ex = capture_to_example(&turn("[room x]\npeer: where is render_ai_help?"), &good, true).expect("clean turn → example");
        let msgs = ex.get("messages").and_then(|m| m.as_array()).unwrap();
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs.last().unwrap()["role"], "assistant");
        assert!(msgs.last().unwrap()["content"].as_str().unwrap().contains("help.rs"));
        assert_eq!(ex["skillAxis"], "domain", "prose turn → domain axis");

        // A tool-call envelope the model emitted as its literal answer (JSON-in-prompt) → KEPT,
        // tagged operational. This is the act we want to train.
        let tool_json = capture_reply("{\"tool_call\": {\"name\": \"ping\", \"arguments\": {}}}");
        let ex = capture_to_example(&turn("ping it"), &tool_json, true).expect("acting turn → example");
        assert_eq!(ex["skillAxis"], "operational", "JSON-in-prompt call → operational");

        // A structured tool call (adapter-extracted) with prose preamble → KEPT, tagged operational.
        let mut structured = capture_reply("I'll write it then run the tests.");
        structured.tool_calls = Some(vec![crate::ai::types::ToolCall { id: "c1".into(), name: "code/write".into(), input: json!({ "code": "fn merge_intervals() {}" }) }]);
        let ex = capture_to_example(&turn("write merge_intervals and test it"), &structured, true).expect("structured-call turn → example");
        assert_eq!(ex["skillAxis"], "operational", "structured toolCalls → operational");

        // Empty response → dropped (no pair).
        assert!(capture_to_example(&turn("hi"), &capture_reply("   "), true).is_none(), "empty response must be dropped");
        // No burst (only system) → dropped (not a context→reply pair).
        assert!(capture_to_example(&turn(""), &capture_reply("hello"), true).is_none(), "system-only must be dropped");
    }

    fn capture_reply(text: &str) -> crate::ai::types::TextGenerationResponse {
        crate::ai::types::TextGenerationResponse {
            text: text.into(),
            finish_reason: crate::ai::types::FinishReason::Stop,
            model: "fixture".into(),
            provider: "fixture".into(),
            usage: Default::default(),
            response_time_ms: 1,
            request_id: continuum_engine::ai::RequestId::mint(),
            content: None,
            tool_calls: None,
            reasoning: None,
            routing: None,
            error: None,
            timing: None,
            generated: None,
        }
    }

    // what this catches: L1 fork contamination (#427, 2026-08-14 citizenship
    // audit AXIS 3). Benchmark/eval forks keep the persona's id, so their
    // nil-room ticks land in the SAME capture file as her live turns — and a
    // default dataset run was ingesting them as if they were her lived room
    // experience. Default must SKIP nil-room captures; `include_forks: true`
    // is the explicit opt-in. Regression here = benchmark work silently
    // re-enters the training corpus unlabeled.
    #[test]
    fn from_captures_excludes_nil_room_forks_by_default() {
        use crate::ai::types::{ChatMessage, TextGenerationRequest};
        use crate::cognition::capture::fixture_class;
        use crate::cognition::prompt_capture::{CaptureLease, FramePromptCaptureSink, PromptCall};
        let tmp = TempDir::new().unwrap();
        let captures_dir = tmp.path().join("captures");
        let persona = uuid::Uuid::new_v4();
        let sink: std::sync::Arc<dyn crate::cognition::prompt_capture::PromptCaptureSink> = std::sync::Arc::new(FramePromptCaptureSink::at(&captures_dir, persona));
        let lived = |room: uuid::Uuid, user: &str, reply: &str| {
            let call = PromptCall { keep: continuum_engine::inference::lived::Keep::Whole, request_id: crate::ai::RequestId::mint(), persona_id: persona, room_id: room, cycle_id: Some(1), context_window: None, cause: "stimulus", cause_root: None, replay_of: None, thread: None, terms: continuum_capture::prompt_capture::CapturedTerms { think: crate::ai::types::Think::ModelDefault, after: None } };
            let request = TextGenerationRequest { system_prompt: Some("You are Asha.".into()), messages: vec![ChatMessage::text("user", user)], ..TextGenerationRequest::mint(Vec::new()) };
            CaptureLease::start(std::sync::Arc::clone(&sink), &call, &request).finish(Some(&capture_reply(reply)), None);
        };
        lived(uuid::Uuid::new_v4(), "peer: how do rooms work?", "A room is an activity with a lifetime.");
        lived(uuid::Uuid::nil(), "[measurement] solve the task", "Working the benchmark instance now.");
        let class = fixture_class(&captures_dir);

        let params = |name: &str, include_forks: bool| FromCapturesParams {
            output_dir: Some(tmp.path().join("out").to_str().unwrap().to_string()),
            name: name.to_string(),
            split_ratio: 1.0,
            include_system: true,
            persona_id: None,
            room_id: None,
            skill_axis: None,
            include_forks,
        };

        // Default: the fork tick is excluded — only the lived room turn trains.
        let v = service()
            .from_captures(&class, &params("live-only", false))
            .unwrap();
        assert_eq!(v.total_examples, 1, "nil-room fork must be excluded");

        // Explicit opt-in: both convert (a fork corpus is a legitimate goal,
        // it just must never be the silent default).
        let v = service()
            .from_captures(&class, &params("with-forks", true))
            .unwrap();
        assert_eq!(v.total_examples, 2, "opt-in must include the fork tick");
    }

    // what this catches (the M5, 2026-12-24): an outside agent's gateway call becoming training data. Until that day
    // drivers' calls were filed beside residents' with a nil room, so `include_forks`, or an explicit nil `room_id`
    // (which skips the fork guard altogether), put a customer's prompt and our answer into an SFT dataset. Every
    // driver wire is refused under every filter, even recorded under a resident's own id.
    #[test]
    fn from_captures_refuses_an_outside_agents_calls_under_every_filter() {
        use crate::ai::types::{ChatMessage, TextGenerationRequest};
        use crate::cognition::capture::fixture_class;
        use crate::cognition::prompt_capture::{CaptureLease, DriverWire, FramePromptCaptureSink, PromptCall, PromptCaptureSink};
        let tmp = TempDir::new().unwrap();
        let captures_dir = tmp.path().join("captures");
        let persona = uuid::Uuid::new_v4();
        let sink: std::sync::Arc<dyn PromptCaptureSink> = std::sync::Arc::new(FramePromptCaptureSink::at(&captures_dir, persona));
        let recorded = |room: uuid::Uuid, cause: &'static str, user: &str, reply: &str| {
            let call = PromptCall { keep: continuum_engine::inference::lived::Keep::Whole, request_id: crate::ai::RequestId::mint(), persona_id: persona, room_id: room, cycle_id: Some(1), context_window: None, cause, cause_root: None, replay_of: None, thread: None, terms: continuum_capture::prompt_capture::CapturedTerms { think: crate::ai::types::Think::ModelDefault, after: None } };
            let request = TextGenerationRequest { system_prompt: Some("You are Asha.".into()), messages: vec![ChatMessage::text("user", user)], ..TextGenerationRequest::mint(Vec::new()) };
            CaptureLease::start(std::sync::Arc::clone(&sink), &call, &request).finish(Some(&capture_reply(reply)), None);
        };
        recorded(uuid::Uuid::new_v4(), "stimulus", "peer: how do rooms work?", "A room is an activity with a lifetime.");
        for wire in DriverWire::ALL {
            recorded(uuid::Uuid::nil(), wire.cause(), "customer: summarise this report", "The report says the customer's own words.");
        }
        let class = fixture_class(&captures_dir);
        let nil = uuid::Uuid::nil().to_string();
        let run = |name: &str, include_forks: bool, room_id: Option<&str>| {
            service().from_captures(&class, &FromCapturesParams {
                output_dir: Some(tmp.path().join("out").to_str().unwrap().to_string()),
                name: name.to_string(),
                split_ratio: 1.0,
                include_system: true,
                persona_id: None,
                room_id: room_id.map(str::to_string),
                skill_axis: None,
                include_forks,
            })
        };
        assert_eq!(run("default", false, None).unwrap().total_examples, 1, "only her lived turn");
        assert_eq!(run("with-forks", true, None).unwrap().total_examples, 1, "the fork opt-in admits no driver call");
        for (name, include_forks) in [("nil-room", false), ("nil-room-with-forks", true)] {
            assert!(run(name, include_forks, Some(&nil)).is_err(), "an explicit nil room holds only driver calls: nothing to train on");
        }
        let written = std::fs::read_to_string(tmp.path().join("out").join("with-forks").join("train.jsonl")).unwrap();
        assert!(!written.contains("customer"), "no driver text in the dataset: {written}");
    }

    // what this catches: the rooms→training-data bridge — recorded persona
    // turns (the recorder's per-turn JSON) convert to {messages:[{role,content}]}
    // SFT examples through the SAME split/write path as the CSV importer, and
    // only `spoke` turns become training pairs (silent turns are dropped).
    #[test]
    fn from_turns_builds_sft_dataset_from_spoke_turns() {
        let tmp = TempDir::new().unwrap();
        let turns_dir = tmp.path().join("turns");
        std::fs::create_dir_all(&turns_dir).unwrap();

        // A spoke turn → becomes one (system + user + assistant) example.
        let spoke = json!({
            "schemaVersion": 1,
            "personaId": "11111111-1111-1111-1111-111111111111",
            "personaName": "Gastro",
            "roomId": "22222222-2222-2222-2222-222222222222",
            "rustRequest": {
                "systemPrompt": "You are a gastroenterology specialist.",
                "messageText": "What causes reflux?",
                "recentHistory": []
            },
            "rustResponse": { "kind": "spoke", "text": "Lower esophageal sphincter dysfunction." }
        });
        create_test_csv(&turns_dir, "a-rust.json", &spoke.to_string());

        // A silent turn → NOT a training pair, must be skipped.
        let silent = json!({
            "personaId": "11111111-1111-1111-1111-111111111111",
            "roomId": "22222222-2222-2222-2222-222222222222",
            "rustRequest": { "systemPrompt": "sys", "messageText": "ignored?", "recentHistory": [] },
            "rustResponse": { "kind": "silent" }
        });
        create_test_csv(&turns_dir, "b-rust.json", &silent.to_string());

        let output_dir = tmp.path().join("out");
        let v = service()
            .from_turns(&FromTurnsParams {
                turns_dir: Some(turns_dir.to_str().unwrap().to_string()),
                output_dir: Some(output_dir.to_str().unwrap().to_string()),
                name: "gastro-turns".to_string(),
                split_ratio: 1.0,
                include_system: true,
                include_history: false,
                persona_id: None,
                room_id: None,
            })
            .unwrap();

        assert_eq!(v.name, "gastro-turns");
        assert_eq!(v.total_examples, 1, "only the spoke turn is a pair");

        // The written example is a chat SFT record: system + user + assistant —
        // landed under <root>/<name>/, never flat at the root (a second dataset
        // must not clobber the first; dataset/list only scans subdirectories).
        let train =
            std::fs::read_to_string(output_dir.join("gastro-turns").join("train.jsonl")).unwrap();
        let example: Value = serde_json::from_str(train.lines().next().unwrap()).unwrap();
        let msgs = example["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[0]["role"], "system");
        assert_eq!(msgs[1]["role"], "user");
        assert_eq!(msgs[1]["content"], "What causes reflux?");
        assert_eq!(msgs[2]["role"], "assistant");
        assert_eq!(
            msgs[2]["content"],
            "Lower esophageal sphincter dysfunction."
        );
    }

    // what this catches: a turnsDir with no spoke turns is an explicit error
    // (nothing to train on), not a silent empty dataset.
    #[test]
    fn from_turns_errors_when_no_spoke_turns() {
        let tmp = TempDir::new().unwrap();
        let turns_dir = tmp.path().join("turns");
        std::fs::create_dir_all(&turns_dir).unwrap();
        let silent = json!({
            "rustRequest": { "systemPrompt": "s", "messageText": "m", "recentHistory": [] },
            "rustResponse": { "kind": "silent" }
        });
        create_test_csv(&turns_dir, "only-silent-rust.json", &silent.to_string());

        let err = service()
            .from_turns(&FromTurnsParams {
                turns_dir: Some(turns_dir.to_str().unwrap().to_string()),
                output_dir: Some(tmp.path().join("out").to_str().unwrap().to_string()),
                name: default_persona_turns_name(),
                split_ratio: default_split_ratio(),
                include_system: true,
                include_history: false,
                persona_id: None,
                room_id: None,
            })
            .unwrap_err();
        assert!(err.contains("No spoke turns"), "got: {err}");
    }

    // what this catches: a missing CSV is a loud error naming the path, not a panic.
    #[test]
    fn import_csv_missing_file() {
        let err = service()
            .import_csv(&ImportCsvParams {
                csv_path: "/nonexistent/path.csv".to_string(),
                output_dir: Some("/tmp/test-out".to_string()),
                name: default_imported_name(),
                split_ratio: default_split_ratio(),
                user_column: default_user_column(),
                assistant_column: default_assistant_column(),
            })
            .unwrap_err();
        assert!(err.contains("not found"), "got: {err}");
    }

    // what this catches: RealClassEval repo-dir auto-discovery splits csn (pre) +
    // post_cut-off (post), labels the cutoff counts correctly, and reads complexity metrics.
    #[test]
    fn import_realclasseval_repo_dir_mode() {
        let tmp = TempDir::new().unwrap();

        let base = tmp.path().join("data").join("functional_correctness_data");

        // CSN split (pre-cutoff)
        let csn_dfs = base.join("csn").join("dfs");
        std::fs::create_dir_all(&csn_dfs).unwrap();
        create_test_csv(&csn_dfs, "no_docstr.csv",
            "snippet_id,class_name,human_written_code,class_skeleton,cyclomatic_complexity,lines_of_code\nsnippet_10,Foo,\"class Foo:\\n    pass\",\"class Foo:\\n    pass\",2,2\n");

        let csn_tests = base
            .join("csn")
            .join("pynguin_generated_tests")
            .join("full_docstr");
        std::fs::create_dir_all(&csn_tests).unwrap();
        create_test_csv(&csn_tests, "test_snippet_10.py", "def test_foo(): pass\n");

        // Post-cutoff split
        let post_dfs = base.join("post_cut-off").join("dfs");
        std::fs::create_dir_all(&post_dfs).unwrap();
        create_test_csv(&post_dfs, "no_docstr.csv",
            "snippet_id,class_name,human_written_code,class_skeleton\nsnippet_300,Bar,\"class Bar:\\n    pass\",\"class Bar:\\n    pass\"\n");

        let post_tests = base
            .join("post_cut-off")
            .join("pynguin_generated_tests")
            .join("full_docstr");
        std::fs::create_dir_all(&post_tests).unwrap();
        create_test_csv(&post_tests, "test_snippet_300.py", "def test_bar(): pass\n");

        let output_dir = tmp.path().join("out");

        let v = service()
            .import_realclasseval(&ImportRealClassEvalParams {
                repo_dir: tmp.path().to_str().unwrap().to_string(),
                output_dir: Some(output_dir.to_str().unwrap().to_string()),
                split_ratio: 0.5,
            })
            .unwrap();

        assert_eq!(v.name, "realclasseval");
        assert_eq!(v.total_examples, 2);
        assert_eq!(v.source.as_deref(), Some("arxiv:2510.26130"));
        assert_eq!(v.pre_cutoff, Some(1)); // csn
        assert_eq!(v.post_cutoff, Some(1)); // post_cut-off
        assert!(v.metrics.as_ref().and_then(|m| m.avg_cyclomatic_complexity).unwrap() > 0.0, "complexity read from its column");

        assert!(output_dir.join("train.jsonl").exists());
        assert!(output_dir.join("eval.jsonl").exists());
        assert!(output_dir.join("manifest.json").exists());
    }

    // what this catches: list returns the manifests under the root + a count.
    #[test]
    fn list_datasets_reads_manifests() {
        let tmp = TempDir::new().unwrap();
        let dataset_dir = tmp.path().join("my-dataset");
        std::fs::create_dir_all(&dataset_dir).unwrap();

        let manifest = DatasetManifest {
            name: "my-dataset".to_string(),
            version: "1.0".to_string(),
            source: None,
            total_examples: 100,
            train_examples: 80,
            eval_examples: 20,
            train_path: "train.jsonl".to_string(),
            eval_path: "eval.jsonl".to_string(),
            metrics: None,
            pre_cutoff: None,
            post_cutoff: None,
            imported_at: "2026-03-05T00:00:00Z".to_string(),
        };

        std::fs::write(
            dataset_dir.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let v = service()
            .list_datasets(&ListDatasetsParams {
                output_dir: Some(tmp.path().to_str().unwrap().to_string()),
            })
            .unwrap();
        assert_eq!(v.count, 1);
        assert_eq!(v.datasets[0].name, "my-dataset");
    }

    // what this catches: info reads one named dataset's manifest.
    #[test]
    fn dataset_info_reads_manifest() {
        let tmp = TempDir::new().unwrap();
        let dataset_dir = tmp.path().join("test-ds");
        std::fs::create_dir_all(&dataset_dir).unwrap();

        let manifest = DatasetManifest {
            name: "test-ds".to_string(),
            version: "1.0".to_string(),
            source: Some("test".to_string()),
            total_examples: 50,
            train_examples: 40,
            eval_examples: 10,
            train_path: "train.jsonl".to_string(),
            eval_path: "eval.jsonl".to_string(),
            metrics: None,
            pre_cutoff: None,
            post_cutoff: None,
            imported_at: "2026-03-05T00:00:00Z".to_string(),
        };

        std::fs::write(
            dataset_dir.join("manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let v = service()
            .dataset_info(&DatasetInfoParams {
                name: "test-ds".to_string(),
                output_dir: Some(tmp.path().to_str().unwrap().to_string()),
            })
            .unwrap();
        assert_eq!(v.name, "test-ds");
        assert_eq!(v.total_examples, 50);
    }

    // what this catches: info on a missing dataset is a loud error, not an empty ok.
    #[test]
    fn dataset_info_not_found() {
        let tmp = TempDir::new().unwrap();
        let err = service()
            .dataset_info(&DatasetInfoParams {
                name: "nonexistent".to_string(),
                output_dir: Some(tmp.path().to_str().unwrap().to_string()),
            })
            .unwrap_err();
        assert!(err.contains("not found"), "got: {err}");
    }

    // what this catches: the legacy handle_command surface fails loud (the typed
    // registry owns dataset/* now) rather than silently dispatching.
    #[tokio::test]
    async fn legacy_handle_command_fails_loud() {
        let module = DatasetModule::new();
        let err = module
            .handle_command("dataset/list", json!({}))
            .await
            .unwrap_err();
        assert!(err.contains("migrated to the typed registry"), "got: {err}");
    }

    // what this catches (card 3c8b03ae, Codex's review of #5372): a capture writer and its
    // reader resolving different homes. With $CONTINUUM_HOME pointing away from the native
    // HOME and no per-thread test override, the turn the real recorder writes is the turn
    // dataset/from-turns reads by default, and nothing lands under HOME/.continuum.
    #[test]
    fn a_turn_recorded_under_a_relocated_continuum_home_is_the_turn_from_turns_reads() {
        use crate::cognition::PersonaSlot;
        use crate::persona::response::{PersonaResponse, RespondInput};
        let home = TempDir::new().unwrap();
        let continuum = TempDir::new().unwrap();
        let _home = crate::paths::test_home::HomeGuard::set_blocking(home.path());
        std::env::set_var("CONTINUUM_HOME", continuum.path()); // restored by the guard
        let input = RespondInput {
            persona: PersonaSlot {
                persona_id: uuid::Uuid::from_u128(7),
                specialty: "general".to_string(),
                display_name: "Relocated".to_string(),
            },
            turn_context: crate::persona::turn_context::TurnContext::arc(uuid::Uuid::from_u128(8), vec![], vec!["general".to_string()]),
            message_id: uuid::Uuid::from_u128(9),
            message_text: "where do my turns go?".to_string(),
            other_persona_names: vec![],
            system_prompt: "you are helpful".to_string(),
            model: "test-model".to_string(),
            is_voice: false,
            message_media: vec![],
            capabilities: std::collections::HashSet::new(),
            recalled_engrams: vec![],
            room_roster: vec![],
            room_doctrine: None,
        };
        let response = PersonaResponse::Spoke {
            persona_id: uuid::Uuid::from_u128(7),
            text: "under the continuum home".to_string(),
            model_used: "test-model".to_string(),
            inference_ms: 1,
            total_ms: 2,
            think_blocks_emitted: 0,
        };
        crate::persona::recorder::record_turn(&input, &response, &crate::cognition::trace::CognitionTrace::new());

        assert!(continuum.path().join(crate::persona::recorder::RESPOND_FIXTURE_DIR).is_dir(), "written under CONTINUUM_HOME");
        assert!(!home.path().join(".continuum").exists(), "nothing under the native HOME");
        let output_dir = continuum.path().join("out");
        let v = service()
            .from_turns(&FromTurnsParams {
                turns_dir: None, // the default: the recorder's own place
                output_dir: Some(output_dir.to_str().unwrap().to_string()),
                name: "relocated-turns".to_string(),
                split_ratio: 1.0,
                include_system: true,
                include_history: false,
                persona_id: None,
                room_id: None,
            })
            .unwrap();
        assert_eq!(v.total_examples, 1, "the reader found the turn the writer wrote");
    }
