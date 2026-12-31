#![cfg(test)]

use super::*;
use crate::cognition::workspace_cycle::WorkspaceCycle;
use crate::cognition::workspace::SalienceArbiter;
use crate::cognition::tool_executor::CallVerdict;
use crate::cognition::tool_executor::NativeBatchOutcome;
use crate::cognition::tool_executor::ParsedToolBatch;
use crate::cognition::tool_executor::ToolError;
use crate::cognition::tool_executor::ToolExecutionContext;
use crate::cognition::tool_executor::ToolExecutor;
use crate::cognition::tool_executor::ToolOutcome;
use crate::ai::types::ToolCall;
use uuid::Uuid;
use async_trait::async_trait;
use std::sync::Arc;
use std::sync::Mutex;

// what this catches (stop-drain S2, Codex): a tool batch running unrecorded. When the turn's
// pre-effect mark cannot be confirmed, nothing is dispatched (the executor is never called),
// the act is unfulfilled, and she is told why in working memory instead of losing it silently.
#[tokio::test]
async fn a_batch_whose_effect_mark_is_refused_never_reaches_the_executor() {
    struct Refused;
    #[async_trait]
    impl crate::cognition::workspace::EffectMark for Refused {
        fn turn(&self) -> Uuid {
            Uuid::nil()
        }
        async fn before(&self, _effect: &crate::cognition::workspace::Effect) -> Result<(), String> {
            Err("obligation store unreachable".into())
        }
    }
    let exec = Arc::new(RecordingExecutor {
        seen_context: Arc::new(Mutex::new(None)),
        result_content: "4\n".into(),
    });
    let adm = admission();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(exec.clone(), adm.clone()));
    let chain = ActChain::new().with_effects(Some(crate::cognition::workspace::EffectGate(Arc::new(Refused))));
    let outcome = apply_act(&cycle, &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "check the math", Uuid::new_v4(), &chain, None, None).await;
    assert!(!outcome.produced_an_act(), "a refused mark is an unfulfilled act: {outcome:?}");
    assert!(exec.seen_context.lock().unwrap().is_none(), "the executor was never called"); // unwrap: test lock
    let told = cycle.acting().expect("the test cycle has hands").working_memory.recent_entries(); // expect: built with_acting above
    assert!(
        told.iter().any(|entry| entry.text.contains("[not run]") && entry.text.contains("obligation store unreachable")),
        "she perceives why her batch did not run"
    );
}

// what this catches (card 286af878; enrico 2026-10-27 02:54Z): a reported-only sentinel call
// recorded as an effect. Eitan's cut turn carried only `tools/<cut at the output limit>`, which never
// runs, yet S2 marked it, so the restart read the turn as uncertain and never handed it back. A
// sentinel-only batch takes no mark: even a gate that refuses every mark does not stop it.
#[tokio::test]
async fn a_sentinel_only_batch_is_no_effect_and_takes_no_mark() {
    struct Refused;
    #[async_trait]
    impl crate::cognition::workspace::EffectMark for Refused {
        fn turn(&self) -> Uuid {
            Uuid::nil()
        }
        async fn before(&self, _effect: &crate::cognition::workspace::Effect) -> Result<(), String> {
            Err("a sentinel must never be marked".into())
        }
    }
    let exec = Arc::new(RecordingExecutor {
        seen_context: Arc::new(Mutex::new(None)),
        result_content: "reported".into(),
    });
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(exec.clone(), admission()));
    let chain = ActChain::new().with_effects(Some(crate::cognition::workspace::EffectGate(Arc::new(Refused))));
    let cut = ToolCall {
        id: "tool-attempt-cut-at-limit".into(),
        name: crate::cognition::tool_executor::command_executor::CUT_AT_LIMIT_SENTINEL.into(),
        input: serde_json::json!({}),
    };
    apply_act(&cycle, &[cut], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "composing a long reply", Uuid::new_v4(), &chain, None, None).await;
    assert!(exec.seen_context.lock().unwrap().is_some(), "the sentinel batch was not refused by the mark"); // unwrap: test lock
    let told = cycle.acting().expect("the test cycle has hands").working_memory.recent_entries(); // expect: built with_acting above
    assert!(!told.iter().any(|entry| entry.text.contains("[not run]")), "no 'not run' notice for a sentinel");
}

// what this catches: a call her generation never committed taking effect through the act seam.
// Valid JSON whose generation the output limit cut, that errored, or that the engine never said
// ended is complete-looking, yet: it takes no pre-effect mark (a gate refusing every mark does not
// stop the turn), and the executor receives it held, never committed (Codex on #5790: the Cut
// status existed only where contribute.rs recomputed it).
#[tokio::test]
async fn valid_json_from_an_uncommitted_generation_takes_no_effect_at_the_act_seam() {
    use crate::ai::types::{CallBatch, CallOrigin, GenerationEnd};
    struct Refused;
    #[async_trait]
    impl crate::cognition::workspace::EffectMark for Refused {
        fn turn(&self) -> Uuid {
            Uuid::nil()
        }
        async fn before(&self, _effect: &crate::cognition::workspace::Effect) -> Result<(), String> {
            Err("a held call must never be marked as an effect".into())
        }
    }
    /// Records how the act seam disposed the batch it was handed.
    #[derive(Clone, Default)]
    struct Disposition(Arc<Mutex<Vec<(usize, usize)>>>);
    #[async_trait]
    impl ToolExecutor for Disposition {
        async fn execute_native_batch(&self, batch: &CallBatch, _context: &ToolExecutionContext) -> Result<NativeBatchOutcome, ToolError> {
            if let Ok(mut seen) = self.0.lock() {
                seen.push((batch.committed().count(), batch.held().count()));
            }
            Ok(NativeBatchOutcome { results: Vec::new(), media: Vec::new(), stored_ids: Vec::new(), verdicts: Vec::new() })
        }
        async fn parse_response(&self, _response_text: &str, _model_family: Option<&str>) -> Result<ParsedToolBatch, ToolError> {
            Ok(ParsedToolBatch { tool_calls: Vec::new(), cleaned_text: String::new(), parse_time_us: 0 })
        }
        async fn store_outcome(&self, _outcome: &ToolOutcome, _context: &ToolExecutionContext) -> Result<Uuid, ToolError> {
            Ok(Uuid::nil())
        }
    }
    let write = ToolCall {
        id: "write-1".into(),
        name: "code/write".into(),
        input: serde_json::json!({"file_path": "src/accounts.rs", "content": "pub fn create() {}"}),
    };
    for end in [GenerationEnd::OutputLimit, GenerationEnd::Failed, GenerationEnd::Unreported] {
        let exec = Disposition::default();
        let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter)).with_acting(body(Arc::new(exec.clone()), admission()));
        let chain = ActChain::new().with_effects(Some(crate::cognition::workspace::EffectGate(Arc::new(Refused))));
        apply_act(&cycle, std::slice::from_ref(&write), CallOrigin::Generated(end), "write the file", Uuid::new_v4(), &chain, None, None).await;
        let told = cycle.acting().expect("the test cycle has hands").working_memory.recent_entries(); // expect: built with_acting above
        assert!(!told.iter().any(|entry| entry.text.contains("[not run]")), "{end:?}: a held call took an effect mark");
        let seen = exec.0.lock().map(|seen| seen.clone()).unwrap_or_default(); // unwrap_or_default: a poisoned test lock reads as nothing seen, which fails below
        assert_eq!(seen, vec![(0, 1)], "{end:?}: the executor got the call held, never committed");
    }
}

// what this catches: an act is scoped to the room it is FOR (one mind is in
// many rooms — the body is room-agnostic, `room_id` flows per-call), the
// observation correlates each call to its result in first person, and the
// outcome becomes a recallable engram. Regresses the multi-room steer + the
// result-as-memory choice (ACTING-ORGANISM §3.3).
#[tokio::test]
async fn apply_act_scopes_to_the_room_and_observes_the_result() {
    let exec = Arc::new(RecordingExecutor {
        seen_context: Arc::new(Mutex::new(None)),
        result_content: "4\n".into(),
    });
    let adm = admission();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(exec.clone(), adm.clone()));

    let room = Uuid::new_v4();
    let acts = match apply_act(
        &cycle,
        &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
        "check the math",
        room,
        &ActChain::new(),
        None,
        None,
    )
    .await
    {
        ActOutcome::Acted { acts } => acts,
        other => panic!("expected Acted, got {other:?}"),
    };
    assert_eq!(acts.len(), 1, "one call → one typed act");
    let obs = &acts[0];

    assert_eq!(
        *exec.seen_context.lock().unwrap(),
        Some(room),
        "the act must be scoped to the room it is for, not a phantom nil room"
    );
    assert_eq!(
        obs.call.name, "code/run",
        "the typed act names the tool it ran"
    );
    // THE RESULT THREADS BACK BY ID — the run-18057-f1 correlation, now a TYPED
    // field the caller reads instead of splitting on "[action #".
    assert_eq!(
        obs.output.result.tool_use_id, obs.call.id,
        "result correlates to the call by tool_use_id, not positional index"
    );
    assert!(
        obs.output.result.content.contains('4'),
        "the hand's result rides the typed output"
    );
    // The recency rendering still names tool + intent + result (byte-stable).
    assert!(obs.render_recall("check the math").contains("code/run"));
    assert!(obs
        .render_recall("check the math")
        .contains("check the math"));
    assert!(obs.render_recall("check the math").contains('4'));
    assert_eq!(
        adm.engram_count(),
        1,
        "the outcome became a recallable memory (result-as-engram)"
    );
    assert!(adm
        .engram_at(0)
        .expect("engram present")
        .content
        .contains('4'));
}

/// A hand whose result came back RUNNING, through an ALIAS, with a body that has
/// already been FOLDED to an unparseable preview — the three conditions the old
/// act seam failed on simultaneously.
struct FoldedRunningExecutor {
    handle: Uuid,
}

#[async_trait]
impl ToolExecutor for FoldedRunningExecutor {
    async fn execute_native_batch(
        &self,
        batch: &crate::ai::types::CallBatch,
        _context: &ToolExecutionContext,
    ) -> Result<NativeBatchOutcome, ToolError> {
        // A double runs only what the classifier committed, as the live executor does.
        let calls: Vec<crate::ai::types::ToolCall> = batch.committed().map(|c| c.call().clone()).collect();
        let calls = calls.as_slice();
        let results = calls
            .iter()
            .map(|c| crate::ai::types::ToolResult {
                tool_use_id: c.id.clone(),
                // What a FOLD actually leaves behind: a head-truncated preview of
                // the JSON. `serde_json::from_str::<ShellExecuteResponse>` on this
                // returns Err — which is precisely why the old re-parse could not
                // recover the handle from a flood-sized result.
                content: format!("{{\"execution_id\":\"{}\",\"status\":\"runni", self.handle),
                is_error: None,
                custody: crate::ai::types::ResultCustody::Pointer { handle: "spill-1".into() },
            })
            .collect();
        Ok(NativeBatchOutcome {
            results,
            media: Vec::new(),
            stored_ids: Vec::new(),
            // The executor decoded the FULL value before folding and carries both
            // facts forward. This is the handoff under test.
            verdicts: calls
                .iter()
                .map(|c| CallVerdict {
                    image: None,
                    additional_images: None,
                    tool_use_id: c.id.clone(),
                    verdict: crate::sdk_codegen::ActVerdict::Declared(
                        crate::sdk_codegen::ToolVerdict::Running,
                    ),
                    dispatch_handle: Some(self.handle),
                    next_commands: Vec::new(),
                    unmet: None,
                })
                .collect(),
        })
    }

    async fn parse_response(
        &self,
        _response_text: &str,
        _model_family: Option<&str>,
    ) -> Result<ParsedToolBatch, ToolError> {
        unreachable!("native only")
    }

    async fn store_outcome(
        &self,
        _outcome: &ToolOutcome,
        _context: &ToolExecutionContext,
    ) -> Result<Uuid, ToolError> {
        Ok(Uuid::nil())
    }
}

// what this catches (Astra on #4352): the CHANGED HANDOFF, under the three
// conditions that broke the old one AT ONCE — the call arrives through the
// declared alias `bash`, the result is still RUNNING, and its body has already
// been folded to an unparseable preview.
//
// The old seam recovered the handle by `serde_json::from_str::<ShellExecuteResponse>`
// on `typed_result.content` behind `call.name.replace('_',"/") == "code/shell"`.
// Each half fails here independently: `bash` never matched the name test, and the
// folded preview does not parse. A batch-only test with a small body under an 8000
// char budget cannot reach either — the body must actually be folded and the name
// must actually be an alias, which is what this fixture forces.
#[tokio::test]
async fn a_folded_running_alias_still_registers_its_dispatch_handle() {
    let handle = Uuid::new_v4();
    let exec = Arc::new(FoldedRunningExecutor { handle });
    let the_body = body(exec.clone(), admission());
    let wm = the_body.working_memory.clone();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(the_body);

    let call = ToolCall {
        id: "fold-1".into(),
        // THE ALIAS, not the canonical name.
        name: "bash".into(),
        input: serde_json::json!({ "command": "cargo test --workspace" }),
    };
    let acts = match apply_act(
        &cycle,
        std::slice::from_ref(&call), crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
        "building",
        Uuid::new_v4(),
        &ActChain::new(),
        None,
        None,
    )
    .await
    {
        ActOutcome::Acted { acts } => acts,
        other => panic!("expected Acted, got {other:?}"),
    };

    // The verdict reached the act seam and survived as the command's own word.
    assert_eq!(
        acts[0].output.verdict,
        crate::sdk_codegen::ActVerdict::Declared(crate::sdk_codegen::ToolVerdict::Running),
        "a running call must arrive at the seam as running, through an alias"
    );

    // AND THE HANDLE REGISTERED — the half that used to need a successful re-parse.
    // Without it the completion event has no label to fold against and the finished
    // build never lands in her working memory.
    let label = wm.dispatched_label(handle).expect(
        "the command-declared handle must register the dispatch even though the body was folded and the name was an alias", // JUSTIFIED: the assertion IS that this is Some
    );
    assert!(
        label.contains("cargo test"),
        "the dispatch is labelled from the call's own command: {label}"
    );

    // And the folded body proves the old path could NOT have done this.
    assert!(
        serde_json::from_str::<crate::code::shell_types::ShellExecuteResponse>(
            &acts[0].output.result.content
        )
        .is_err(),
        "the fixture's body must genuinely not parse, or this test proves nothing"
    );
}

/// A hand that refuses every call with typed next moves naming `next`, as the live executor
/// carries them from a command's refusal.
struct RefusingExecutor {
    next: Vec<String>,
    /// The required field the refused call lacked, when that is why it was refused.
    unmet: Option<crate::cognition::tool_head::Unmet>,
}

#[async_trait]
impl ToolExecutor for RefusingExecutor {
    async fn execute_native_batch(
        &self,
        batch: &crate::ai::types::CallBatch,
        _context: &ToolExecutionContext,
    ) -> Result<NativeBatchOutcome, ToolError> {
        let calls: Vec<crate::ai::types::ToolCall> = batch.committed().map(|c| c.call().clone()).collect();
        Ok(NativeBatchOutcome {
            results: calls
                .iter()
                .map(|c| crate::ai::types::ToolResult {
                    tool_use_id: c.id.clone(),
                    content: "[invalid] nothing to submit".into(),
                    is_error: Some(true),
                    custody: crate::ai::types::ResultCustody::Unsaved,
                })
                .collect(),
            media: Vec::new(),
            stored_ids: Vec::new(),
            verdicts: calls
                .iter()
                .map(|c| CallVerdict {
                    image: None,
                    additional_images: None,
                    tool_use_id: c.id.clone(),
                    verdict: crate::sdk_codegen::ActVerdict::Declared(crate::sdk_codegen::ToolVerdict::Failed),
                    dispatch_handle: None,
                    next_commands: self.next.clone(),
                    unmet: self.unmet.clone(),
                })
                .collect(),
        })
    }

    async fn parse_response(&self, _response_text: &str, _model_family: Option<&str>) -> Result<ParsedToolBatch, ToolError> {
        unreachable!("native only")
    }

    async fn store_outcome(&self, _outcome: &ToolOutcome, _context: &ToolExecutionContext) -> Result<Uuid, ToolError> {
        Ok(Uuid::nil())
    }
}

// what this catches (Aiko on the M5, 2026-11-13 22:40-23:26Z, review card 149f1391): a refusal
// whose next moves she cannot call, so she repeats the refused call. The commands a refusal names
// as her next moves load into her tool head at the act seam, callable on her next act.
#[tokio::test]
async fn a_refusals_next_moves_load_into_her_tool_head() {
    let exec = Arc::new(RefusingExecutor { next: vec!["work/note".to_owned(), "work/state".to_owned()], unmet: None });
    let the_body = body(exec, admission());
    let wm = the_body.working_memory.clone();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter)).with_acting(the_body);
    let call = ToolCall { id: "submit-1".into(), name: "work_submit".into(), input: serde_json::json!({ "card_id": "149f1391" }) };
    let room = Uuid::new_v4();
    let outcome = apply_act(
        &cycle,
        std::slice::from_ref(&call),
        crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
        "submitting",
        room,
        &ActChain::new(),
        None,
        None,
    )
    .await;
    assert!(matches!(outcome, ActOutcome::Acted { .. }), "{outcome:?}");
    assert_eq!(wm.tool_head().hold_at(continuum_base::time::EpochMs::now(), Some(crate::cognition::context_streams::activity::of_room(room))).tail, ["work/note", "work/state"], "every move the refusal names is loaded");
}

// what this catches (Aris on the M5, 2026-12-27): a call refused for a required field reaching her as words only, so
// nothing could tell her own slip from a head a build left without that field. The typed record reaches her tool
// head at the act seam, where her faculty reads it against the tool list she holds.
#[tokio::test]
async fn a_call_refused_for_a_required_field_reaches_her_tool_head() {
    let unmet = crate::cognition::tool_head::Unmet { verb: "work/note".into(), field: "after".into() };
    let exec = Arc::new(RefusingExecutor { next: Vec::new(), unmet: Some(unmet.clone()) });
    let the_body = body(exec, admission());
    let wm = the_body.working_memory.clone();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter)).with_acting(the_body);
    let call = ToolCall { id: "note-1".into(), name: "work_note".into(), input: serde_json::json!({ "card_id": "149f1391" }) };
    let room = Uuid::new_v4();
    let outcome = apply_act(
        &cycle,
        std::slice::from_ref(&call),
        crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
        "noting",
        room,
        &ActChain::new(),
        None,
        None,
    )
    .await;
    assert!(matches!(outcome, ActOutcome::Acted { .. }), "{outcome:?}");
    assert!(wm.tool_head().hold_at(continuum_base::time::EpochMs::now(), Some(crate::cognition::context_streams::activity::of_room(room))).any_unmet(|met| *met == unmet), "the field her call lacked is kept for her faculty");
}

// what this catches: with no hands (no ActingBody on the cycle), the driver
// ABSTAINS rather than fabricating a result — the no-hands path that used to
// live in the faculty now lives here (the faculty only emits the Act verdict).
#[tokio::test]
async fn apply_act_without_hands_abstains() {
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter));
    assert!(
        matches!(
            apply_act(
                &cycle,
                &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
                "try",
                Uuid::new_v4(),
                &ActChain::new(),
        None,
        None,
    )
            .await,
            ActOutcome::NoHands
        ),
        "no hands → NoHands, never a fabricated success"
    );
}

// what this catches: a batch-level executor failure (channel down) abstains
// rather than admitting a fabricated outcome the mind would then "remember" as
// fact ([[fallbacks-are-illegal-fail-loud]]).
#[tokio::test]
async fn apply_act_abstains_when_the_hand_fails() {
    let adm = admission();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(Arc::new(FailingExecutor), adm.clone()));
    assert!(
        matches!(
            apply_act(
                &cycle,
                &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished),
                "run",
                Uuid::new_v4(),
                &ActChain::new(),
        None,
        None,
    )
            .await,
            ActOutcome::ExecutorError { .. }
        ),
        "a batch-level failure surfaces as ExecutorError, distinct from NoHands"
    );
    assert_eq!(adm.engram_count(), 0, "a failed act admits no memory");
}

// what this catches (card fe8554d2): her calls carry the generation that issued them, bound by
// the act seam, so work/submit can tie a submission to the turn that made it. Every call of one
// act (two submits in one batch) carries the same generation; an act with no generation is not
// stamped; hands that cannot stamp still act, unstamped, as before.
#[tokio::test]
async fn an_acts_calls_carry_the_generation_that_issued_them() {
    #[derive(Clone)]
    struct StampingExecutor {
        issued: Option<crate::ai::RequestId>,
        seen: Arc<Mutex<Vec<Option<crate::ai::RequestId>>>>,
    }
    #[async_trait]
    impl ToolExecutor for StampingExecutor {
        fn issued_by(&self, generation: crate::ai::RequestId) -> Option<Arc<dyn ToolExecutor>> {
            Some(Arc::new(Self { issued: Some(generation), seen: self.seen.clone() }))
        }
        async fn execute_native_batch(
            &self,
            batch: &crate::ai::types::CallBatch,
            _context: &ToolExecutionContext,
        ) -> Result<NativeBatchOutcome, ToolError> {
            // A double runs only what the classifier committed, as the live executor does.
            let calls: Vec<crate::ai::types::ToolCall> = batch.committed().map(|c| c.call().clone()).collect();
            let calls = calls.as_slice();
            if let Ok(mut seen) = self.seen.lock() {
                seen.extend(calls.iter().map(|_| self.issued.clone()));
            }
            Ok(NativeBatchOutcome {
                results: calls
                    .iter()
                    .map(|c| crate::ai::types::ToolResult {
                        tool_use_id: c.id.clone(),
                        content: "ok".into(),
                        is_error: None,
                        custody: crate::ai::types::ResultCustody::Unsaved,
                    })
                    .collect(),
                media: Vec::new(),
                stored_ids: Vec::new(),
                verdicts: Vec::new(),
            })
        }
        async fn parse_response(&self, _response_text: &str, _model_family: Option<&str>) -> Result<ParsedToolBatch, ToolError> {
            Ok(ParsedToolBatch { tool_calls: Vec::new(), cleaned_text: String::new(), parse_time_us: 0 })
        }
        async fn store_outcome(&self, _outcome: &ToolOutcome, _context: &ToolExecutionContext) -> Result<Uuid, ToolError> {
            Ok(Uuid::nil())
        }
    }
    let seen_of = |exec: &StampingExecutor| match exec.seen.lock() {
        Ok(seen) => seen.clone(),
        Err(poisoned) => panic!("stamp record poisoned: {poisoned}"),
    };
    let two_submits = [
        ToolCall { id: "submit-1".into(), name: "work/submit".into(), input: serde_json::json!({"card_id": "a"}) },
        ToolCall { id: "submit-2".into(), name: "work/submit".into(), input: serde_json::json!({"card_id": "b"}) },
    ];

    let generation = crate::ai::RequestId::mint();
    let exec = StampingExecutor { issued: None, seen: Arc::new(Mutex::new(Vec::new())) };
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(Arc::new(exec.clone()), admission()));
    let stamped = apply_act(&cycle, &two_submits, crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "submit both", Uuid::new_v4(), &ActChain::new(), None, Some(generation)).await;
    assert!(matches!(stamped, ActOutcome::Acted { .. }), "{stamped:?}");
    assert_eq!(seen_of(&exec), vec![Some(generation); 2], "one act, one issuing generation, every call");

    let exec = StampingExecutor { issued: None, seen: Arc::new(Mutex::new(Vec::new())) };
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body(Arc::new(exec.clone()), admission()));
    let unstamped = apply_act(&cycle, &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "no generation", Uuid::new_v4(), &ActChain::new(), None, None).await;
    assert!(matches!(unstamped, ActOutcome::Acted { .. }), "{unstamped:?}");
    assert_eq!(seen_of(&exec), vec![None], "no generation, no stamp");

    let plain = Arc::new(RecordingExecutor { seen_context: Arc::new(Mutex::new(None)), result_content: "ok".into() });
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter)).with_acting(body(plain, admission()));
    let acted = apply_act(&cycle, &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "cannot stamp", Uuid::new_v4(), &ActChain::new(), None, Some(crate::ai::RequestId::mint())).await;
    assert!(matches!(acted, ActOutcome::Acted { .. }), "hands that cannot stamp still act: {acted:?}");
}

// what this catches (card e7a53122, #6383): her words and her acts published as one kind of line. Her words are
// conversation; her act lines are a receipt, which wakes nobody (airc #1726 wakes on any conversation). The slot is a
// process-global fn pointer, so a reader takes only its own rooms: parallel tests' lines never reach an assertion.
static CAPTURED: parking_lot::Mutex<Vec<crate::cognition::extensions::RoomReceipt>> = parking_lot::Mutex::new(Vec::new());

fn capture(receipt: crate::cognition::extensions::RoomReceipt) -> crate::cognition::extensions::SlotFuture<Option<Result<(), crate::cognition::extensions::InRoomError>>> {
    CAPTURED.lock().push(receipt);
    Box::pin(async move { Some(Ok(())) })
}

/// What was published into `room` as `line`. The guard is dropped on return: the next batch publishes through the same
/// capture, and parking_lot is not reentrant.
fn published(room: Uuid, line: continuum_airc_protocol::LineKind) -> Vec<String> {
    CAPTURED.lock().iter().filter(|r| r.room == room && r.line == line).map(|r| r.text.to_string()).collect()
}

// The receipt block only radiates through an executor that EXPOSES the core CommandExecutor
// with a message bus wired — the live persona's wiring. RecordingExecutor alone returns None
// from command_executor(), so both planes stay silent behind apply.rs's bus gate and this test
// would prove nothing (CI proved exactly that: messages 0, right 1). This double keeps
// RecordingExecutor's canned success and adds exactly that exposure, no more — an empty
// registry, since nothing dispatches through it; the bus is what the gate reads.
struct BusExposedExecutor {
    inner: RecordingExecutor,
    cmd: Arc<crate::runtime::command_executor::CommandExecutor>,
}

fn bus_exposed() -> Arc<BusExposedExecutor> {
    let cmd = Arc::new(
        crate::runtime::command_executor::CommandExecutor::new(Arc::new(crate::runtime::ModuleRegistry::new()))
            .with_message_bus(Arc::new(crate::runtime::message_bus::MessageBus::new())),
    );
    Arc::new(BusExposedExecutor {
        inner: RecordingExecutor { seen_context: Arc::new(Mutex::new(None)), result_content: "ok\n".into() },
        cmd,
    })
}

#[async_trait]
impl ToolExecutor for BusExposedExecutor {
    fn command_executor(&self) -> Option<Arc<crate::runtime::command_executor::CommandExecutor>> {
        Some(self.cmd.clone())
    }
    async fn execute_native_batch(
        &self,
        batch: &crate::ai::types::CallBatch,
        context: &ToolExecutionContext,
    ) -> Result<NativeBatchOutcome, ToolError> {
        self.inner.execute_native_batch(batch, context).await
    }
    async fn parse_response(&self, response_text: &str, model_family: Option<&str>) -> Result<ParsedToolBatch, ToolError> {
        self.inner.parse_response(response_text, model_family).await
    }
    async fn store_outcome(&self, outcome: &ToolOutcome, context: &ToolExecutionContext) -> Result<Uuid, ToolError> {
        self.inner.store_outcome(outcome, context).await
    }
}
#[tokio::test]
async fn a_batch_speaks_her_words_and_traces_her_acts() {
    use crate::cognition::extensions;
    use crate::cognition::working_memory::WorkingMemory;
    use continuum_airc_protocol::LineKind;

    let room = Uuid::new_v4();
    let quiet_room = Uuid::new_v4(); // a batch that only acted: no words recorded for it
    extensions::install_room_voice(capture);

    let wm = Arc::new(WorkingMemory::new(3));
    wm.record_action_statement("I checked the math", room);
    let exec = bus_exposed();
    let cycle = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body_with_wm(exec, admission(), wm));
    let _outcome = apply_act(&cycle, &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "check the math", room, &ActChain::new(), None, None).await;

    let spoken = published(room, LineKind::Spoken);
    assert_eq!(spoken.len(), 1, "her words lead as conversation: exactly one spoken line");
    assert!(spoken[0].contains("I checked the math"), "the spoken line carries her words");
    assert!(!spoken[0].contains('⚙'), "no act rides her words");
    assert_eq!(published(room, LineKind::Receipt).len(), 1, "the act lines ride one receipt per batch");

    // A batch with only acts speaks no line at all.
    let wm2 = Arc::new(WorkingMemory::new(3));
    let exec2 = bus_exposed();
    let cycle2 = WorkspaceCycle::new(Vec::new(), Arc::new(SalienceArbiter))
        .with_acting(body_with_wm(exec2, admission(), wm2));
    let _outcome = apply_act(&cycle2, &[tool_call()], crate::ai::types::CallOrigin::Generated(crate::ai::types::GenerationEnd::Finished), "check again", quiet_room, &ActChain::new(), None, None).await;

    assert!(published(quiet_room, LineKind::Spoken).is_empty(), "a batch that only acted says nothing");
    assert_eq!(published(quiet_room, LineKind::Receipt).len(), 1, "its acts are still traced");
}
