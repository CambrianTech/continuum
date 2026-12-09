#![cfg(test)]

use super::*;

// what this catches: f09424d4, Kimi's actual ask vanished while the
// newest one-line result became only board counts / a clipping notice.
// Inspect the REQUEST the adapter received, including the paid schemas
// and planned reply reserve, not an intermediate text helper.
#[tokio::test]
async fn prompt_preserves_stimulus_and_large_action_on_the_wire() {
    // Exercise every byte remainder at the grounding boundary: a floor
    // per name/body used to charge less than their concatenated bytes.
    for padding in 0..3 {
        use crate::cognition::working_memory::WorkingMemory;
        use crate::cognition::workspace::Burst;

        let window = 32_768u32;
        let persona = Uuid::new_v4();
        let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
            FinishReason::Stop,
            "PASS",
            None,
        )]));
        let wm = Arc::new(WorkingMemory::new(8));
        let result = format!(
            "src/lib.rs:42: concrete_review_target\n{{\"payload\":\"{}\"}}\nclaimable_now: 29\ntotal_on_board: 43",
            "x".repeat(window as usize * 2),
        );
        // saved, as the act path saves every result too large to keep in RAM (`spill`)
        wm.record_receipt_typed(
            &[],
            &result,
            None,
            crate::ai::types::ResultCustody::Whole {
                handle: "wire-evidence".into(),
            },
        );
        let faculty =
            LlmDeliberationFaculty::new(persona, "Ivar", "You are Ivar.", adapter.clone())
                .with_context_window(window)
                .with_tools(vec![read_tool()])
                .with_working_memory(wm);
        let room = crate::identity::ActivityRoom::from_uuid(Uuid::new_v4()).unwrap();
        // The STIMULUS carries the squeeze now. It used to be the oversized action
        // result that forced `completion_reserve` to yield, and a result can no
        // longer do that: it is capped at its share of the window with the
        // remainder demoted to history (an unbounded required result was muting
        // citizens outright — 836 refusals, zero acts, 2026-09-10). The stimulus
        // IS still irreducible and unbounded — she cannot answer a question she was
        // not given — so the reserve-yield property this test covers is exercised
        // through the one required item that legitimately has no ceiling.
        let stimulus: &str = Box::leak(
            format!(
                "Review PR #3858 against its actual source. {}",
                "supporting detail the reviewer sent inline ".repeat(1_200)
            )
            .into_boxed_str(),
        );
        let update = Arc::new(crate::cognition::conversation::IncomingMessage {
            work: None,
            media: Vec::new(),
            event_id: Uuid::new_v4(),
            lamport: 1,
            peer_id: Uuid::new_v4(),
            room_id: Uuid::new_v4(),
            text: format!(
                "A colleague's additional evidence: {}",
                "retained evidence ".repeat(80)
            ),
        });
        let mut ws = Workspace::new(Burst::from_turns(
            room,
            vec![
                BurstTurn::attributed(
                    true,
                    "Ivar",
                    "I completed the previous independent activity.",
                    Some(0),
                ),
                BurstTurn::attributed(false, "Reviewer", stimulus, Some(1)),
                BurstTurn::attributed(true, "Ivar", "I fetched the board.", Some(2)),
                BurstTurn::perception("The board projection refreshed."),
            ],
        ));
        ws.workspace_deliverable = true;
        ws.room_updates = Arc::new(vec![Arc::clone(&update)]);
        ws.broadcast.push(
            Contribution::context(
                FacultyId::Custom(crate::cognition::faculty_ids::WALL.into()),
                format!(
                    "Held activity context: continue independent source review.{}",
                    "x".repeat(padding)
                ),
                0.9,
                "held claims",
            )
            .standing_grounding(),
        );

        let unfitted = faculty.messages_unfitted(&ws, None);
        assert_eq!(
            unfitted
                .history
                .iter()
                .filter(|message| message.role == "assistant")
                .count(),
            2,
            "extracting the stimulus must not coalesce the self turns on opposite sides"
        );
        // The fixture's RESULT is big — that is what this test exercises. It used
        // to assert `required_tokens()` itself exceeded the prefill target, which
        // is now impossible BY DESIGN: an action result is capped at its share of
        // the window and the remainder is demoted to history (an unbounded required
        // result was muting citizens outright — 836 refusals, zero acts, 2026-09-10).
        // The fixture property is asserted where it actually lives now.
        assert!(
            PromptCalibration::default().estimate_all(&[ChatMessage::text("user", result.clone())])
                > crate::inference::prefill_rate::UNMEASURED_FILL_FLOOR_TOKENS,
            "fixture must present a genuinely oversized action result — measured \
                     against the substrate's own unmeasured-box fill floor, since the \
                     `30 × 500` product this used to compare with was the defect"
        );
        let view = faculty.prompt_view(&ws);
        assert!(view.capacity_error.is_none(), "{view:?}");
        // The reply and the prompt negotiate in ONE allocation: the required stimulus and
        // result are never traded, the reply always keeps its floor and claims no more than
        // its measured need (the cold prior here). What the fixture must still prove is that
        // the oversized result rides the wire inside the window (asserted below).
        assert!(
            view.completion_reserve == 1,
            "the reply keeps its floor and claims no more than its need: {}",
            view.completion_reserve
        );
        let contribution = faculty
            .contribute(&ws)
            .await
            .expect("a verdict or named fault");
        assert!(contribution.fault.is_none(), "{:?}", contribution.fault);
        assert_eq!(adapter.call_count(), 1);
        let seen = adapter.seen.lock().unwrap();
        let request = &seen[0];
        assert!(
            request
                .messages
                .iter()
                .any(|message| message.content_text().ends_with(&update.text)),
            "room updates must survive alongside the original task and complete result"
        );
        assert!(request
            .messages
            .iter()
            .any(|message| message.content_text().contains(stimulus)));
        // WHAT IS GUARANTEED ON THE WIRE (FOCUS-CONTRACT rule 4). The 2026-09-10 mute (one
        // `code/read` required whole, 836 refusals) was first cured by a head cut at a window
        // share (`split_action_result`); that cut is gone. Her newest result is irreducible at its
        // whole in the one allocation: whole when it fits, else its first page, which names the
        // handle she reads on through. Either way it is the last thing she reads.
        let ending = result
            .rsplit_once('\n')
            .map(|(_, last)| last)
            .filter(|last| !last.is_empty())
            .unwrap_or(result.as_str());
        let last = request
            .messages
            .last()
            .expect("test: a request has messages")
            .content_text();
        assert!(
            last.ends_with(ending) || last.contains("wire-evidence"),
            "her newest result is the last thing she reads, whole or as a page naming its handle"
        );

        // The held card's context reaches her in the assembled-context message after her
        // view, never the system message, which is hers in every room (2026-10-23).
        assert!(request
            .messages
            .iter()
            .any(|m| m.content_text().contains("Held activity context")));
        assert!(!request
            .system_prompt
            .as_ref()
            .unwrap()
            .contains("Held activity context"));
        let schema_tokens =
            crate::cognition::tool_surface::tool_surface_tokens_of(request.tools.as_ref().unwrap());
        assert_eq!(schema_tokens, faculty.prompt_view(&ws).tools.tokens);
        let prompt_tokens =
            LlmDeliberationFaculty::framing_cost(request.system_prompt.as_ref().unwrap())
                + PromptCalibration::default().estimate_all(&request.messages)
                + schema_tokens;
        // An act's cap is the room its prompt leaves (`request_allowance`), never below the
        // reserve the plan sized her view beside.
        assert_eq!(
            request.max_tokens,
            request_allowance(
                TurnKind::Act,
                true,
                view.completion_reserve,
                window,
                prompt_tokens
            )
            .ok(),
            "the act's cap is the window's room after its prompt"
        );
        assert!(request.max_tokens.unwrap() >= view.completion_reserve);
        let wire_tokens = prompt_tokens + request.max_tokens.unwrap() as usize;
        assert!(
            wire_tokens <= window as usize,
            "wire {wire_tokens} > window {window}"
        );
    }
}

// what this catches: the reply taking from REQUIRED input, and an act sent with less than her
// need. A mind whose measured turn is far larger than a small seat (12,000 tokens of think +
// answer on an 8,192 window) still has her whole stimulus and her act's result in her view: the
// reply never takes from required content. But the act is NOT sent with what is left: a cap below
// her measured need spends itself on her think and cuts her at its first sentence (the M5,
// 2026-11-04, a95afe3d1: 302 of 414 acts). It is refused as the typed IrreducibleShortfall, with
// no request, and waits for a window that holds her need (`act_output_room.rs`).
#[tokio::test]
async fn an_8192_window_keeps_required_content_and_refuses_an_act_past_her_need() {
    use crate::cognition::working_memory::WorkingMemory;
    use crate::cognition::working_set::{EmissionStop, WorkingSetRegistry};
    let home = tempfile::tempdir().expect("isolated fixture emission storage");
    let _native = crate::paths::NativeHomeOverride::install(home.path());
    let window = 8_192u32;
    let persona = Uuid::new_v4();
    let reg = WorkingSetRegistry::new();
    for tick in 1..=3 {
        reg.record_emission_in_memory(persona, 12_000, 9_000, EmissionStop::Landed, tick);
    }
    let need = reg.need_of(persona).expect("measured");
    assert!(
        need.total() > window,
        "the fixture's need exceeds the whole seat"
    );
    let wm = Arc::new(WorkingMemory::new(8));
    let result = format!(
        "src/schema.rs:7: accounts_table_defined\n{}",
        "column detail ".repeat(40)
    );
    wm.record_receipt(&result);
    let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
        FinishReason::Stop,
        "PASS",
        None,
    )]));
    let faculty =
        LlmDeliberationFaculty::new(persona, "Benchy", "You are Benchy.", adapter.clone())
            .with_context_window(window)
            .with_tools(vec![read_tool()])
            .with_working_set(reg)
            .with_working_memory(wm);
    let ws = writing_workspace(crate::identity::ActivityRoom::mint(), 40, true);

    let view = faculty.prompt_view(&ws);
    assert!(view.capacity_error.is_none(), "{:?}", view.capacity_error);
    // Her view's EPOCH START (this first view starts her epoch and sizes it, Codex on #5779): on an
    // act her view's collapsed minimum is required, so a reply whose measured need exceeds the
    // window never shares it away at the start: her view is shown, and nothing refused it.
    assert!(
        view.budget_fault.is_none(),
        "her view's start was not refused: {:?}",
        view.budget_fault
    );
    assert!(
        view.refit.grounding_at > 0,
        "her view is shown at its start, at least at its collapsed minimum"
    );
    let view_text = view.user_text();
    assert!(
        view_text.contains("Write the migration file now"),
        "the stimulus is in her view"
    );
    assert!(
        view_text.contains("accounts_table_defined"),
        "the act's result is in her view"
    );
    let short = view
        .output_shortfall
        .expect("her need past the window is typed");
    assert!(short.needed > window && short.window == window, "{short:?}");
    let contribution = faculty.contribute(&ws).await.expect("a typed refusal");
    let refusal = contribution
        .capacity_refusal
        .as_ref()
        .expect("refused for capacity");
    let refused = refusal
        .output_room
        .clone()
        .expect("typed as her output room"); // JUSTIFIED: test fixture
    assert!(
        refused.needed > window && refused.window == window,
        "{refused:?}"
    );
    assert_eq!(
        adapter.call_count(),
        0,
        "never sent with less than her need"
    );
}

// what this catches (Codex on #5779: required means refuse if underfunded, never mint budget;
// Joel 2026-11-07: "Rejection should be rare"): the cognition refusal boundary. A window that holds
// exactly her act's HARD LIMITS (framing's irreducible blocks and collapsed menu, the required
// input, her newest result at its coarsest, every verb at its pointer, her last move, her view at
// its collapsed minimum) proceeds, every part collapsed and the reply at what is left (the
// reply-only shortfall, which does not refuse); one token less refuses the turn typed
// (`capacity_error`), never a raised start. Her hands whole are not a floor: a window below them
// collapses them.
#[test]
fn a_turn_whose_input_floors_exactly_fit_proceeds_and_one_token_short_is_refused_typed() {
    let build = |window: u32| {
        LlmDeliberationFaculty::new(
            Uuid::new_v4(),
            "Benchy",
            "You are Benchy.",
            Arc::new(ScriptedAdapter::new(vec![])),
        )
        .with_context_window(window)
        .with_tools(vec![read_tool()])
    };
    let ws = writing_workspace(crate::identity::ActivityRoom::mint(), 40, true);
    let roomy = build(65_536).prompt_view(&ws);
    let receipt = roomy
        .allocation
        .as_ref()
        .expect("test: the view names its allocation"); // JUSTIFIED: test fixture
    let input = |source: &str| {
        [
            "framing",
            "required_input",
            "newest_result",
            "tools",
            "last_move",
        ]
        .contains(&source)
            || source.starts_with("view/")
    };
    let floors: u32 = receipt
        .claims
        .iter()
        .filter(|claim| input(&claim.source))
        .map(|claim| claim.floor)
        .sum();
    let whole: u32 = receipt
        .claims
        .iter()
        .filter(|claim| input(&claim.source) && !claim.source.starts_with("view/"))
        .map(|claim| claim.grant)
        .sum();
    let view_floors: u32 = receipt
        .claims
        .iter()
        .filter(|claim| claim.source.starts_with("view/"))
        .map(|claim| claim.floor)
        .sum();
    assert!(
        floors < whole + view_floors,
        "precondition: her parts collapse below their whole: floors {floors}, whole {}",
        whole + view_floors
    );
    let collapsing = build(whole + view_floors - 1).prompt_view(&ws);
    assert!(
        collapsing.capacity_error.is_none(),
        "one token under her parts whole collapses a part, never refuses: {:?}",
        collapsing.capacity_error
    );
    let fits = build(floors).prompt_view(&ws);
    assert!(
        fits.capacity_error.is_none(),
        "exactly her input floors: the turn proceeds: {:?}",
        fits.capacity_error
    );
    assert!(fits.budget_fault.is_none(), "{:?}", fits.budget_fault);
    let short = build(floors - 1).prompt_view(&ws);
    assert!(
        short.capacity_error.is_some(),
        "one token short of her input floors: refused typed for capacity"
    );
    assert!(
        short.budget_fault.is_none(),
        "a capacity refusal, never a broken-contract fault: {:?}",
        short.budget_fault
    );
}

// what this catches: an indivisible oversized stimulus, room update or active
// result must fault before inference, including self-ticks with no chat turns.
// It must still publish demand, so refusal cannot freeze a small window.
//
// An oversized STANDING GROUNDING unit is the deliberate exception, and cases 3-4
// pin it: enrichment sheds, the turn proceeds. This test asserted the opposite
// until 2026-09-09, which is how the mute survived — a green test defending the
// defect. Live that day: Kimi held `hard-rs/expr_eval` on a 28,160-token lane and
// took a `work_turn` every 15 s that produced `act=0 model_ms=0`, because 613
// tokens of standing grounding did not fit and the grounding error outranked every
// other check. She kept the card while refusing, so the round could never end.
// Payload requiredness is unchanged; only the enrichment's shortfall stopped being
// fatal.
#[tokio::test]
async fn prompt_capacity_fault_keeps_demand_and_never_calls_the_adapter() {
    use crate::cognition::working_memory::WorkingMemory;
    use crate::cognition::working_set::WorkingSetRegistry;

    let window = 8192u32;
    for oversized_part in 0..5 {
        let persona = Uuid::new_v4();
        // Part 0 (the oversized stimulus) must never reach the adapter, so an EMPTY script
        // proves it. Parts 1-4 bound, shed or collapse and go on to think, so they need a
        // real response — reaching the model is the outcome those cases assert.
        let adapter = Arc::new(ScriptedAdapter::new(if oversized_part != 0 {
            vec![make_response(FinishReason::Stop, "PASS", None)]
        } else {
            vec![]
        }));
        let registry = WorkingSetRegistry::new();
        let wm = Arc::new(WorkingMemory::new(8));
        let oversized = "payload ".repeat(window as usize);
        let mut ws = if oversized_part == 0 {
            Workspace::new(&oversized)
        } else if oversized_part == 1 {
            // saved, as the act path saves every result too large to keep whole: with its handle
            // she reads it at a level, never a refusal (FOCUS-CONTRACT rule 4)
            wm.record_receipt_typed(
                &[],
                &format!("{oversized}\nclaimable_now: 29\ntotal_on_board: 43"),
                None,
                crate::ai::types::ResultCustody::Whole {
                    handle: "capacity-evidence".into(),
                },
            );
            let mut ws = Workspace::new("");
            ws.turns.clear();
            ws.self_initiated = true;
            ws
        } else if oversized_part >= 3 {
            let mut ws = Workspace::new("original task stays required");
            let grounding = Contribution::context(
                FacultyId::Custom("standing-activity".into()),
                oversized,
                0.9,
                "activity",
            )
            .standing_grounding();
            ws.broadcast.push(if oversized_part == 4 {
                grounding.trailing()
            } else {
                grounding.session_stable()
            });
            ws
        } else {
            wm.record_receipt("complete active result");
            let mut ws = Workspace::new("original task stays required");
            ws.room_updates = Arc::new(vec![Arc::new(
                crate::cognition::conversation::IncomingMessage {
                    work: None,
                    media: Vec::new(),
                    event_id: Uuid::new_v4(),
                    lamport: 1,
                    peer_id: Uuid::new_v4(),
                    room_id: Uuid::new_v4(),
                    text: oversized,
                },
            )]);
            ws
        };
        ws.now_ms = Some(1);
        let faculty =
            LlmDeliberationFaculty::new(persona, "Ivar", "You are Ivar.", adapter.clone())
                .with_context_window(window)
                .with_working_memory(wm)
                .with_working_set(registry.clone());
        // Parts 3-4 shed their standing grounding (#3954), part 1's oversized saved
        // result arrives at a level naming its handle, and part 2's room update is a turn
        // of her view that collapses to its handle (`chat/history`) — all four now THINK
        // instead of refusing. What still faults is the genuinely irreducible payload:
        // the stimulus (part 0), the question she is answering.
        let bounded_case = oversized_part != 0;
        let grounding_case = bounded_case;
        let view = faculty.prompt_view(&ws);
        if oversized_part == 2 {
            assert!(
                view.messages
                    .iter()
                    .any(|m| m.content_text().contains("reread with chat/history")),
                "an oversized room update is never unknown: the index names where it is"
            );
        }
        if grounding_case {
            assert!(
                view.capacity_error.is_none(),
                "an unaffordable STANDING SOURCE sheds; it must not refuse the                          turn (part {oversized_part}): {:?}",
                view.capacity_error
            );
        } else {
            let error = view
                .capacity_error
                .expect("indivisible input exceeds the real window");
            assert!(error.required_tokens > error.budget_tokens);
        }
        let outcome = faculty
            .contribute(&ws)
            .await
            .expect("capacity is a named substrate fault");
        if grounding_case {
            assert!(
                outcome.fault.is_none(),
                "shedding enrichment is not a fault (part {oversized_part}): {:?}",
                outcome.fault
            );
            assert_eq!(
                adapter.call_count(),
                1,
                "she reached the model — that IS the fix (part {oversized_part})"
            );
        } else {
            assert!(
                outcome.fault.is_none(),
                "capacity is not a failed generation"
            );
            assert!(outcome.capacity_refusal.is_some());
            assert!(
                outcome.decision.is_none(),
                "capacity refusal is not a citizen choosing Pass"
            );
            assert_eq!(
                adapter.call_count(),
                0,
                "do not submit a footer or clipping notice"
            );
        }
        // Demand is published either way — a refusal must never freeze a small
        // window, and neither must a shed.
        assert!(registry.demand_of(persona).unwrap().peak_tokens > window);
    }
}

// what this catches: a native tool-use response (FinishReason::ToolUse with
// calls) becomes a `Decision::Act` carrying those exact calls — NOT executed
// here, NOT re-generated. Single shot: exactly one model call. Regression here
// means the faculty either swallowed the action or silently ran it (the old
// in-faculty agent loop we removed). The model's separated reasoning rides
// along as the act's `intent` (so the resulting engram records WHY she acted).
#[tokio::test]
async fn tool_use_response_becomes_an_act_verdict() {
    let persona = Uuid::new_v4();
    let room = Uuid::new_v4();
    let public = "I will remove the cursor, preserve truncation, then verify the callers.";
    let memory = Arc::new(crate::cognition::working_memory::WorkingMemory::new(16));
    memory.set_scope(Some("task-a".into()));
    let call = ToolCall {
        id: "t1".to_string(),
        name: "code/read".to_string(),
        input: json!({ "path": "deploy.md" }),
    };
    let mut resp = make_response(FinishReason::ToolUse, public, Some(vec![call.clone()]));
    resp.reasoning = Some("I should check deploy.md to answer.".to_string());
    let adapter = Arc::new(ScriptedAdapter::new(vec![resp]));

    // Real window: at the ctor default the framing alone starves msg_budget
    // to 0 — the exact state the delib.prompt.starved guard now refuses
    // (these two tests silently exercised the blank-prompt bug path for
    // months; the scripted adapter masked it).
    let faculty = LlmDeliberationFaculty::new(persona, "Ivar", "You are Ivar.", adapter.clone())
        .with_tools(vec![read_tool()])
        .with_working_memory(memory.clone())
        .with_context_window(32_768);

    let mut ws = Workspace::new("teammate asks: did the deploy fix land?");
    ws.activity_room_id = room;
    let c = faculty.contribute(&ws).await.expect("verdict");

    match c.decision {
        Some(Decision::Act { calls, intent, .. }) => {
            assert_eq!(calls.len(), 1, "the one requested call rides the verdict");
            assert_eq!(calls[0].name, "code/read");
            assert_eq!(calls[0].input, json!({ "path": "deploy.md" }));
            assert_eq!(intent, "I should check deploy.md to answer.");
        }
        other => panic!("expected Act, got {other:?}"),
    }
    // SINGLE SHOT — the faculty never re-generated (no in-faculty loop).
    assert_eq!(adapter.call_count(), 1, "one generation, one verdict");
    memory.record_receipt("code/read returned the cursor declaration and its callers");
    // No optional WM bid: seven competing faculties evicted it in the live
    // receipt. Authored action continuity must survive that same boundary.
    assert!(ws.broadcast.is_empty());
    let prompt = faculty.messages_unfitted(&ws, None);
    let required = prompt.required_tokens();
    let fitted = faculty
        .fit_messages(prompt, required)
        .expect("required continuity fits");
    assert!(fitted
        .messages
        .iter()
        .any(|message| { message.role == "assistant" && message.content_text() == public }));
    assert!(fitted.messages.iter().any(|message| {
        message
            .content_text()
            .contains("cursor declaration and its callers")
    }));
    ws.activity_room_id = Uuid::new_v4();
    assert!(
        faculty
            .messages_unfitted(&ws, None)
            .action_statement
            .is_none(),
        "another room cannot inherit it"
    );
    ws.activity_room_id = room;
    memory.set_scope(Some("task-b".into()));
    assert!(
        faculty
            .messages_unfitted(&ws, None)
            .action_statement
            .is_none(),
        "another task cannot inherit it"
    );
    memory.set_scope(Some("task-a".into()));
    memory.record_settlement("finished", Some(room));
    assert!(
        faculty
            .messages_unfitted(&ws, None)
            .action_statement
            .is_none(),
        "settlement ends this decision"
    );
}

// what this catches: the one budget's invariant (goal 7, `prompt/budget.rs`). A prompt whose
// charged cost plus reserve is over its window is a named budget fault, never a prompt made
// to comply by cutting it: a real assembled prompt checked against its own window passes,
// and the same prompt forced against a window one token short faults, with every message it
// was handed still there and her view still leading it.
#[test]
fn an_over_budget_prompt_is_a_budget_fault_never_a_clipped_prompt() {
    use crate::cognition::llm_deliberation_faculty::prompt::BudgetLedger;
    use crate::cognition::workspace::Burst;

    let window = 32_768u32;
    let faculty = LlmDeliberationFaculty::new(
        Uuid::new_v4(),
        "Ivar",
        "You are Ivar.",
        Arc::new(ScriptedAdapter::new(vec![])),
    )
    .with_context_window(window)
    .with_tools(vec![read_tool()]);
    let room =
        crate::identity::ActivityRoom::from_uuid(Uuid::new_v4()).expect("fixture room is non-nil");
    let mut turns: Vec<_> = (0..40)
        .map(|i| {
            BurstTurn::attributed(
                i % 2 == 0,
                if i % 2 == 0 { "Ivar" } else { "Peer" },
                format!("turn_{i} ").repeat(40),
                Some(i),
            )
        })
        .collect();
    turns.push(BurstTurn::attributed(
        false,
        "Peer",
        "What changed?",
        Some(41),
    ));
    let view = faculty.prompt_view(&Workspace::new(Burst::from_turns(room, turns)));
    assert!(view.budget_fault.is_none(), "{:?}", view.budget_fault);
    let in_view = |v: &DeliberationPromptView| {
        v.messages[..v.refit.grounding_at]
            .iter()
            .any(|m| m.content_text().contains("turn_0 "))
    };
    assert!(in_view(&view), "her view leads the prompt");
    let framing = LlmDeliberationFaculty::framing_cost(&view.system);
    let tools = view.estimated_prompt_tokens
        - framing
        - PromptCalibration::default().estimate_all(&view.messages);
    let charged = view.estimated_prompt_tokens + view.completion_reserve as usize;
    let ledger = |context_window: usize| BudgetLedger {
        context_window: context_window as u32,
        calibration: PromptCalibration::default(),
        completion_reserve: view.completion_reserve as usize,
        system: &view.system,
        tool_tokens: tools,
        messages: &view.messages,
        view_len: view.refit.grounding_at,
        grounding_len: view.refit.grounding_len,
        framing_grant: 0,
        required_grant: 0,
        history_grant: 0,
        grounding_grant: 0,
        view_grant: 0,
    };
    assert!(
        faculty.budget_violation(&ledger(charged)).is_none(),
        "at its window the prompt complies"
    );
    let fault = faculty
        .budget_violation(&ledger(charged - 1))
        .expect("one token over is a budget fault");
    assert!(fault.contains("prompt budget violated"), "{fault}");
    assert!(in_view(&view), "nothing was cut to comply");
}

// what this catches (Codex on #5491): a tail her destination can no longer take, either silently
// dropped (she is offered a head missing verbs she was told she had) or turned into a lost turn.
// The typed refusal rebuilds her request ONCE on the activity's own surface, with no tail, and
// sends it; a second refusal after that rebuild is a named fault, never a loop.
#[tokio::test]
async fn a_refused_tail_rebuilds_her_request_without_it_once() {
    use crate::ai::inference_error::InferenceError;
    use crate::cognition::workspace::Burst;

    for refusals in [1usize, 2] {
        let persona = Uuid::new_v4();
        let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
            FinishReason::Stop,
            "PASS",
            None,
        )]));
        let mut left = refusals;
        *adapter.on_request.lock().expect("fixture request hook") =
            Some(Box::new(move |_request| {
                (left > 0).then(|| {
                    left -= 1;
                    InferenceError::TailToolsUnreachable {
                        model: "scripted".into(),
                    }
                })
            }));
        let faculty =
            LlmDeliberationFaculty::new(persona, "Ivar", "You are Ivar.", adapter.clone())
                .with_context_window(32_768)
                .with_tools(vec![read_tool()]);
        let ws = Workspace::new(Burst::from_turns(
            crate::identity::ActivityRoom::mint(),
            vec![BurstTurn::attributed(
                false,
                "Peer",
                "Read src/lib.rs and tell me what it exports.",
                Some(1),
            )],
        ));
        let contribution = faculty
            .contribute(&ws)
            .await
            .expect("a verdict or named fault");
        let seen = adapter.seen.lock().expect("fixture requests");
        assert_eq!(
            seen.len(),
            2,
            "one refusal, one rebuilt send: never a third ({refusals} refusals)"
        );
        let rebuilt = &seen[1];
        assert!(
            rebuilt.tail_tools.is_none(),
            "the rebuilt request carries no tail"
        );
        let offered: Vec<&str> = rebuilt
            .tools
            .as_deref()
            .into_iter()
            .flatten()
            .map(|tool| tool.name.as_str())
            .collect();
        let activity = faculty
            .tool_surface()
            .select(&ws.room_affordances, &ws.held.move_commands());
        let expected: Vec<&str> = activity
            .specs
            .iter()
            .flat_map(|specs| specs.iter())
            .map(|tool| tool.name.as_str())
            .collect();
        assert!(
            !offered.is_empty() && offered == expected,
            "she is offered exactly her activity's surface: {offered:?}"
        );
        if refusals == 1 {
            assert!(
                contribution.fault.is_none(),
                "the rebuilt request answered: {:?}",
                contribution.fault
            );
        } else {
            assert!(
                contribution.fault.is_some(),
                "a refusal after the rebuild is a named fault"
            );
        }
    }
}

// what this catches: a prompt built on a broken allocator contract sent anyway (Codex on #5564).
// An allocator answering for the wrong number of view sources is a GrantMismatch; it reaches the
// turn's budget_fault and contribute refuses it before the adapter is ever called. The room is
// longer than the window, so her view must start from the allocator's grants: a view that fits
// and keeps appending prices no start (`turnover_due`) and builds nothing from them.
#[tokio::test(flavor = "current_thread")]
async fn an_allocator_answering_for_the_wrong_sources_refuses_the_turn_before_dispatch() {
    use crate::cognition::workspace::Burst;
    let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
        FinishReason::Stop,
        "PASS",
        None,
    )]));
    let faculty =
        LlmDeliberationFaculty::new(Uuid::new_v4(), "Ivar", "You are Ivar.", adapter.clone())
            .with_context_window(32_768)
            .with_tools(vec![read_tool()]);
    let room = crate::identity::ActivityRoom::mint();
    let turns: Vec<_> = (0..20)
        .map(|i| {
            BurstTurn::attributed(
                i % 2 == 0,
                if i % 2 == 0 { "Ivar" } else { "Peer" },
                format!("line {i} ").repeat(1_000),
                Some(i),
            )
        })
        .collect();
    let ws = Workspace::new(Burst::from_turns(room, turns));
    crate::cognition::llm_deliberation_faculty::prompt::SHORT_GRANTS.with(|short| short.set(true));
    let outcome = faculty.contribute(&ws).await;
    crate::cognition::llm_deliberation_faculty::prompt::SHORT_GRANTS.with(|short| short.set(false));
    let fault = outcome
        .expect("a contribution")
        .fault
        .expect("the turn is refused");
    assert!(
        format!("{fault:?}").contains("could not be sized"),
        "{fault:?}"
    );
    assert_eq!(adapter.call_count(), 0, "nothing was sent to inference");
}

// ─── An act's two output channels (the M5, 2026-11-04) ───────────────────────

// what this catches: an act's cap set to her measured reply grant. On the M5 (prompt captures,
// 2026-11-04) windows were 31-43k while acts carried max_tokens 518-809, sized from read-sized
// acts, so every write-shaped call arrived cut (`__malformed_tool_arguments`, finish `length`,
// 22 since 11:00Z). An act's cap is the room its prompt leaves under strict admission, never
// below the reserve her view was sized beside; a pass keeps its grant.
#[test]
fn an_acts_cap_is_its_windows_room_and_a_pass_keeps_its_grant() {
    let (window, prompt, reserve) = (40_960u32, 25_000usize, 700u32);
    assert_eq!(
        request_allowance(TurnKind::Act, true, reserve, window, prompt),
        Ok(window - prompt as u32 - 1)
    );
    assert_eq!(
        request_allowance(TurnKind::Pass, true, reserve, window, prompt),
        Ok(reserve),
        "a measured pass carries its grant"
    );
    assert_eq!(
        request_allowance(TurnKind::Pass, false, reserve, window, prompt),
        Ok(window - prompt as u32 - 1),
        "an unmeasured pass carries the room its prompt leaves, once"
    );
    assert!(
        request_allowance(TurnKind::Act, true, reserve, window, window as usize).is_err(),
        "a prompt that leaves less than the reserve is refused, never a cap past the window"
    );
}

// what this catches: the same M5 receipt (2026-11-04) end to end. On a 40,960 window a mind whose
// measured need is read-sized (700 tokens; Aiko's acts carried 676-701) sends an act whose
// max_tokens is the room past her prompt, while the reserve her view is sized beside stays her
// measured need; a mind with no hands (a pass) on the same window and need sends its grant verbatim.
#[tokio::test]
async fn an_act_on_a_large_window_with_a_small_need_sends_the_room() {
    use crate::cognition::working_set::{EmissionStop, WorkingSetRegistry};
    let home = tempfile::tempdir().expect("isolated fixture emission storage");
    let _native = crate::paths::NativeHomeOverride::install(home.path());
    let window = 40_960u32;
    let persona = Uuid::new_v4();
    let reg = WorkingSetRegistry::new();
    for tick in 1..=3 {
        reg.record_emission_in_memory(persona, 700, 400, EmissionStop::Landed, tick);
    }
    for hands in [true, false] {
        let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
            FinishReason::Stop,
            "PASS",
            None,
        )]));
        let faculty =
            LlmDeliberationFaculty::new(persona, "Aiko", "You are Aiko.", adapter.clone())
                .with_context_window(window)
                .with_tools(if hands { vec![read_tool()] } else { Vec::new() })
                .with_working_set(reg.clone());
        let ws = writing_workspace(crate::identity::ActivityRoom::mint(), 40, false);
        assert_eq!(
            faculty.turn_kind(&ws) == TurnKind::Act,
            hands,
            "precondition: a mind with hands acts, one without passes"
        );
        let view = faculty.prompt_view(&ws);
        assert!(
            view.completion_reserve <= 700,
            "precondition: a read-sized grant: {}",
            view.completion_reserve
        );
        let contribution = faculty
            .contribute(&ws)
            .await
            .expect("a verdict or named fault");
        assert!(contribution.fault.is_none(), "{:?}", contribution.fault);
        let seen = adapter.seen.lock().unwrap();
        let request = &seen[0];
        let prompt = LlmDeliberationFaculty::framing_cost(request.system_prompt.as_ref().unwrap())
            + PromptCalibration::default().estimate_all(&request.messages)
            + request.tools.as_ref().map_or(0, |tools| {
                crate::cognition::tool_surface::tool_surface_tokens_of(tools)
            }); // map_or: a mind with no hands sends no schemas
        let cap = request.max_tokens.expect("the reply is bounded");
        if hands {
            assert!(
                cap as usize >= window as usize - prompt - 1,
                "an act's cap is the window's room: {cap}"
            );
            assert!(
                cap > view.completion_reserve,
                "and larger than her read-sized grant"
            );
            assert!(
                prompt + (cap as usize) < window as usize,
                "inside the window, under strict admission"
            );
        } else {
            assert_eq!(
                cap, view.completion_reserve,
                "a pass is unchanged: its grant, verbatim"
            );
        }
    }
}

// what this catches: an act whose cap was the room past an ESTIMATED prompt refused because the
// engine counted more. When her reserve still fits beside the measured prompt, the cap shrinks to
// the measured room and the same view is sent again, never refit (refitting against the sent room
// would drop her view to make space for a cap that only follows it).
#[tokio::test]
async fn an_acts_room_refusal_shrinks_the_cap_and_keeps_her_view() {
    use crate::ai::inference_error::InferenceError;
    let window = 40_960u32;
    let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
        FinishReason::Stop,
        "PASS",
        None,
    )]));
    let mut excess = Some(500u32);
    *adapter.on_request.lock().unwrap() = Some(Box::new(move |request| {
        let excess = excess.take()?;
        let prompt = LlmDeliberationFaculty::framing_cost(request.system_prompt.as_deref().unwrap_or_default()) // unwrap_or_default: test fixture, no system prompt costs none
            + PromptCalibration::default().estimate_all(&request.messages)
            + request.tools.as_deref().map_or(0, crate::cognition::tool_surface::tool_surface_tokens_of); // map_or: no tools, no schemas
        Some(InferenceError::ContextExceeded {
            requested: prompt as u32 + excess,
            available: window,
        })
    }));
    let faculty =
        LlmDeliberationFaculty::new(Uuid::new_v4(), "Aris", "You are Aris.", adapter.clone())
            .with_context_window(window)
            .with_tools(vec![read_tool()]);
    let ws = writing_workspace(crate::identity::ActivityRoom::mint(), 40, true);
    let contribution = faculty
        .contribute(&ws)
        .await
        .expect("a verdict or named fault");
    assert!(
        contribution.fault.is_none() && contribution.capacity_refusal.is_none(),
        "{:?}",
        contribution.fault
    );
    let seen = adapter.seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        2,
        "the refused act and one resend at the measured room"
    );
    assert_eq!(
        serde_json::to_value(&seen[0].messages).unwrap(),
        serde_json::to_value(&seen[1].messages).unwrap(),
        "her view is sent unchanged"
    );
    let (first, second) = (seen[0].max_tokens.unwrap(), seen[1].max_tokens.unwrap());
    assert_eq!(
        first - second,
        500,
        "the cap gives up exactly what the engine counted beyond the estimate"
    );
}

// what this catches: a write cut at the output limit (the M5, 2026-11-04: write-shaped calls as
// `__malformed_tool_arguments` with finish `length`) read as a cut THOUGHT or run as a call. It is
// a cut of the ANSWER channel: nothing runs, she gets the cut-act record and its sentinel, the cut
// records her answer as its bound, and that peak is held for her retry so the next claim has room.
#[tokio::test]
async fn a_tool_call_cut_at_the_limit_is_an_answer_cut_held_for_the_retry() {
    use crate::cognition::working_memory::WorkingMemory;
    use crate::cognition::working_set::WorkingSetRegistry;
    let home = tempfile::tempdir().expect("isolated fixture emission storage");
    let _native = crate::paths::NativeHomeOverride::install(home.path());
    let persona = Uuid::new_v4();
    let write = ToolCall {
        id: "call-write".into(),
        name: "code/write".into(),
        input: crate::ai::types::UnparsedArguments::Cut {
            raw: "{\"path\":\"src/accounts.rs\",\"content\":\"pub fn create_accounts(".into(),
        }
        .into_input(),
    };
    let mut cut = make_response(FinishReason::Length, "", Some(vec![write]));
    cut.usage.output_tokens = 900;
    let adapter = Arc::new(ScriptedAdapter::new(vec![cut]));
    let wm = Arc::new(WorkingMemory::new(8));
    let reg = WorkingSetRegistry::new();
    let faculty = LlmDeliberationFaculty::new(persona, "Aiko", "You are Aiko.", adapter.clone())
        .with_context_window(40_960)
        .with_tools(vec![read_tool()])
        .with_working_set(reg.clone())
        .with_working_memory(wm.clone());
    let ws = writing_workspace(crate::identity::ActivityRoom::mint(), 0, true);
    let contribution = faculty
        .contribute(&ws)
        .await
        .expect("a verdict or named fault");
    match contribution.decision {
        Some(Decision::Act { calls, .. }) => {
            assert_eq!(calls.len(), 1);
            assert_eq!(
                calls[0].name,
                crate::cognition::tool_executor::command_executor::CUT_AT_LIMIT_SENTINEL,
                "a cut call is reported as a cut act, never run and never a cut thought"
            );
        }
        other => panic!("expected the cut-act sentinel, got {other:?}"),
    }
    let peak = reg
        .emission_of(persona)
        .expect("the cut was measured")
        .peak_tokens;
    assert_eq!(peak, 900, "the peak is what she wrote");
    assert_eq!(
        reg.need_of(persona).and_then(|n| n.answer_at_least),
        Some(900),
        "her answer is a bound, raised at once"
    );
    assert_eq!(
        wm.pending_emission_peak(ws.activity_room_id),
        peak,
        "held for the retry"
    );

    // Codex on #5779: an incomplete tool call never executes, even when its arguments happen to
    // parse whole. Finish `length` means the model did not commit the call (the reply was cut by
    // the window, as the typed IrreducibleShortfall lets an act proceed with a reply at what is
    // left): it is reported as the cut-act sentinel, never run.
    let parsed = ToolCall {
        id: "call-read".into(),
        name: "code/read".into(),
        input: json!({ "file_path": "src/accounts.rs" }),
    };
    let adapter = Arc::new(ScriptedAdapter::new(vec![make_response(
        FinishReason::Length,
        "",
        Some(vec![parsed]),
    )]));
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "Aiko", "You are Aiko.", adapter)
        .with_context_window(40_960)
        .with_tools(vec![read_tool()]);
    let contribution = faculty
        .contribute(&ws)
        .await
        .expect("a verdict or named fault");
    match contribution.decision {
        Some(Decision::Act { calls, .. }) => {
            assert_eq!(
                calls.len(),
                1,
                "the cut call is not among the calls that run: {calls:?}"
            );
            assert_eq!(
                calls[0].name,
                crate::cognition::tool_executor::command_executor::CUT_AT_LIMIT_SENTINEL
            );
        }
        other => panic!(
            "expected the cut-act sentinel for a parseable call cut at the limit, got {other:?}"
        ),
    }
}
