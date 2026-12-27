#![cfg(test)]

use super::*;

// what this catches: THE echo-loop fix. A mixed thread (peer → self → peer)
// must reach the model as ROLE-ATTRIBUTED messages — the persona's own earlier
// posts as `assistant`, peers' as `user` — not flattened into one `user` blob.
// The old single-`user`-message assembly fed the persona its own words back as
// if a peer had said them, so it re-explained / re-proposed and looped ("Would
// you like me to start?"). Role separation is what lets the model see "I already
// said that" and move on. Regressing to a flat blob brings the loop back.
#[test]
fn mixed_thread_attributes_self_to_assistant_and_peers_to_user() {
    use crate::cognition::workspace::Burst;
    let persona = Uuid::new_v4();
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let faculty = LlmDeliberationFaculty::new(
        persona,
        "Asha",
        "You are Asha, a thoughtful engineer on the grid.",
        adapter,
    )
    .with_context_window(8192);

    let room = crate::identity::ActivityRoom::mint();
    let turns = vec![
        BurstTurn::attributed(false, "Operator", "can you summarize the thread?", Some(1)),
        BurstTurn::attributed(true, "Asha", "I propose using bart-large-cnn.", Some(2)),
        BurstTurn::attributed(false, "Operator", "go ahead.", Some(3)),
    ];
    let ws = Workspace::new(Burst::from_turns(room, turns));
    let view = faculty.prompt_view(&ws);

    // Three turns alternate roles → three messages, user/assistant/user.
    // Trailing extra user turn = the #152 [context] bounds fact
    // (always present). The steps-ledger is gated on a wired
    // WorkingMemory (this harness faculty has none), so no ledger
    // message here — the ledger-specific behavior is pinned in
    // steps_ledger_renders_receipts_and_explicit_zero_case below.
    // …plus the presence contract, which stands in her view as its own block
    // (cached once per epoch, not re-sent each act; a block leads a first start),
    // and the short live line naming it, still ask-last (the 2026-10-25 framing split).
    assert!(
        view.messages.iter().map(|m| m.role.as_str()).eq(["user", "user", "assistant", "user", "user", "user"]),
        "view: {view:?}"
    );
    let text_of = |m: &crate::ai::types::ChatMessage| match &m.content {
        crate::ai::types::MessageContent::Text(t) => t.clone(),
        _ => String::new(),
    };
    assert!(
        view.messages.iter().any(|m| text_of(m).starts_with("[Presence]\n")),
        "the presence contract stands in her view as its block"
    );
    assert!(
        view.messages.iter().any(|m| text_of(m).contains("[In force this turn: Presence")),
        "the live line names the contract in force"
    );
    assert!(
        view.messages
            .iter()
            .any(|m| matches!(&m.content, crate::ai::types::MessageContent::Text(t) if t.contains("[context] 3 input turns were available before prompt fitting"))),
        "the [context] bounds fact states the visible window"
    );

    // The persona's own line is the `assistant` turn and carries NO name prefix
    // (her own voice; the system prompt forbids self-prefixing). Peers' lines are
    // `user` turns prefixed with the author so several speakers stay distinct.
    let assistant = &view.messages[2];
    assert_eq!(assistant.role, "assistant");
    assert_eq!(
        assistant.content_text(),
        "[occurred 1970-01-01T00:00:00.002Z] I propose using bart-large-cnn."
    );
    assert!(
        !assistant.content_text().contains("Asha:"),
        "the persona's own turn must not be self-prefixed: {assistant:?}"
    );
    assert!(view.messages[1]
        .content_text()
        .starts_with("[occurred 1970-01-01T00:00:00.001Z] Operator: "));
    // Perception facts are GROUNDING inserted BEFORE the final ask (the last user
    // turn), so the ask stays LAST where the model answers it — not the bracketed
    // meta, which it would otherwise parrot (2026-07-20 humaneval parrot fix). Here
    // the layout is [[Presence] (the standing contract, a block of her
    // view, leading a first start), Joel, Asha(assistant), [context]-fact, the live line,
    // Joel-ask]: the grounding sits at [3], after her view and before the ask, and the ask
    // is last.
    assert!(
        view.messages[3].content_text().starts_with("[context]"),
        "grounding fact sits after her view and before the ask: {:?}",
        view.messages[3]
    );
    assert!(
        view.messages
            .last()
            .unwrap()
            .content_text()
            .starts_with("[occurred 1970-01-01T00:00:00.003Z] Operator: "),
        "the ask (last peer turn) stays LAST, after the grounding facts"
    );
}

#[test]
// what this catches (card d33e928a, Kimi 2026-09-26): the front-drop emptied a
// turn's whole optional history with no receipt — room messages, operator
// direction included, gone before compose and nothing said. The fit now accounts
// for what it kept and dropped, and says when it emptied the history.
fn fit_receipt_names_what_it_dropped_and_when_it_emptied_the_history() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "T", "You are T.", adapter);
    let history: Vec<ChatMessage> = (0..12)
        .map(|i| ChatMessage::text("user", format!("room {i} {}", "word ".repeat(95))))
        .collect();
    let stimulus = ChatMessage::text("user", "operator: do the thing ".repeat(40));
    let prompt = |history: Vec<ChatMessage>| PromptMessages {
        streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
        result_pointers: Vec::new(),
        input_identity: [0; 32],
        grounding_at: 0,
        history,
        stimulus: Some(stimulus.clone()),
        latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
    };
    let required = prompt(Vec::new()).required_tokens();
    let total: usize = history.iter().map(LlmDeliberationFaculty::message_cost).sum();

    // Room for everything: nothing dropped, the receipt says so.
    let roomy = faculty.fit_messages(prompt(history.clone()), required + total).expect("fits");
    assert_eq!(roomy.receipt.dropped_messages, 0);
    assert_eq!(roomy.receipt.kept_messages, 12);
    assert!(!roomy.receipt.emptied());

    // A budget that holds the stimulus and a little history: some dropped, some kept.
    let tight = faculty.fit_messages(prompt(history.clone()), required + total / 2).expect("fits");
    assert!(tight.receipt.dropped_messages > 0 && tight.receipt.kept_messages > 0, "{:?}", tight.receipt);
    assert_eq!(tight.receipt.dropped_messages + tight.receipt.kept_messages, 12);
    assert!(tight.receipt.dropped_tokens >= total - total / 2, "exactly what the budget needs, in whole messages: {:?}", tight.receipt);

    // A budget that holds only the stimulus: the whole history goes, and the
    // receipt says emptied (the turn Kimi could not see).
    let starved = faculty.fit_messages(prompt(history), required).expect("the stimulus fits");
    assert!(starved.receipt.emptied(), "{:?}", starved.receipt);
    assert_eq!(starved.receipt.dropped_tokens, total);
    assert_eq!(starved.receipt.history_budget, 0);
    assert!(starved.messages.iter().any(|m| m.content_text() == stimulus.content_text()),
        "the stimulus itself is never optional");
}

// what this catches: a fit that cuts mid-message, keeps more than its budget, opens on an answer
// without its question, or drops more than the budget needs. Her view's epoch owns the prefix's
// byte-stability (the quantized front drop that once did is gone: what this fits is this act's
// fresh tail or its refused prompt, never the next act's prefix), so the fit drops whole messages,
// oldest first, exactly as many as it must.
#[test]
fn fit_drops_whole_oldest_messages_and_opens_on_a_cluster_opener() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "T", "You are T.", adapter);
    let msgs: Vec<ChatMessage> = (0..40)
        .map(|i| ChatMessage::text("user", format!("m{i} {}", "word ".repeat(95))))
        .collect();
    let budget = 2000;
    // Twenty acts, each appending one message: every fit holds its budget and drops no message
    // the budget could have held.
    let mut last_fit: Vec<ChatMessage> = Vec::new();
    for n in 20..=40 {
        let fit = faculty
            .fit_messages(
                PromptMessages {
                    streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
                    result_pointers: Vec::new(),
                    input_identity: [0; 32],
                    grounding_at: 0,
                    history: msgs[..n].to_vec(),
                    stimulus: None,
                    latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
                },
                budget,
            )
            .expect("whole history suffix fits")
            .messages;
        assert!(!fit.is_empty());
        let kept = PromptCalibration::default().estimate_all(&fit);
        assert!(kept <= budget, "act {n}: kept {kept} over its budget {budget}");
        let dropped = n - fit.len();
        if dropped > 0 {
            let one_more = LlmDeliberationFaculty::message_cost(&msgs[dropped - 1]);
            assert!(kept + one_more > budget, "act {n}: the oldest dropped message would have fit");
        }
        last_fit = fit;
    }
    // Whole messages only at the front: the first fitted message is one
    // of the originals, never a mid-message shear.
    let first = last_fit.first().unwrap().content_text();
    assert!(
        msgs.iter().any(|m| m.content_text() == first),
        "front message must be a whole original message"
    );
    // CLUSTER GRANULARITY (Joel 9/1): the window must open on a clean
    // opener — when the quantized cut lands on an assistant answer or a
    // tool-result continuation, the front advances past the fragment.
    let mut clustered: Vec<ChatMessage> = Vec::new();
    for i in 0..30 {
        clustered.push(ChatMessage::text(
            "user",
            format!("q{i} {}", "word ".repeat(60)),
        ));
        clustered.push(ChatMessage::text(
            "assistant",
            format!("a{i} {}", "word ".repeat(60)),
        ));
    }
    let fit = faculty
        .fit_messages(
            PromptMessages {
                streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
                result_pointers: Vec::new(),
                input_identity: [0; 32],
                grounding_at: 0,
                history: clustered,
                stimulus: None,
                latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
            },
            budget,
        )
        .expect("whole history suffix fits")
        .messages;
    assert_eq!(
        fit.first().unwrap().role,
        "user",
        "the window must never open on an answer without its question"
    );
    // The fitted suffix honors the budget.
    assert!(
        PromptCalibration::default().estimate_all(&last_fit) <= budget,
        "fitted cost {} exceeds budget {budget}",
        PromptCalibration::default().estimate_all(&last_fit)
    );
    // A quantum larger than the optional history must not evict every
    // message on a quiet self-tick with no external stimulus or result.
    let ambient = || PromptMessages {
        streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
        result_pointers: Vec::new(),
        input_identity: [0; 32],
        grounding_at: 0,
        history: vec![
            ChatMessage::text("user", "old situation ".repeat(30)),
            ChatMessage::text("user", "current situation ".repeat(20)),
        ],
        stimulus: None,
        latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
    };
    let ambient_cost =
        LlmDeliberationFaculty::message_cost(ambient().history.last().unwrap());
    let fitted = faculty
        .fit_messages(ambient(), ambient_cost)
        .unwrap()
        .messages;
    assert_eq!(fitted.len(), 1);
    assert_eq!(fitted[0].content_text(), "current situation ".repeat(20));
    assert!(faculty.fit_messages(ambient(), ambient_cost - 1).is_err());
}

// what this catches: anything placed after the ask, where bracketed meta gets answered and
// parroted in its place (the 2026-07-20 humaneval fix), or behind the pinned result, which
// stays last.
#[test]
fn the_pinned_result_rides_last_and_nothing_rides_after_the_ask() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "T", "You are T.", adapter);
    let prompt = |result: bool| PromptMessages {
        streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
        result_pointers: Vec::new(),
        input_identity: [0; 32], grounding_at: 0,
        history: vec![ChatMessage::text("user", "[work turn] fix the bug")],
        stimulus: Some(ChatMessage::text("user", "the ask")),
        latest_result: result.then(|| ChatMessage::text("user", "Full result of your most recent action")).into_iter().collect(), action_statement: None, pricing: PromptCalibration::default(),
    };
    let order = |result: bool| -> Vec<String> {
        faculty.fit_messages(prompt(result), 100_000).expect("test: fits").messages.iter()
            .map(|m| m.content_text().lines().next().unwrap_or("").to_string()).collect()
    };
    assert_eq!(order(true), vec![
        "[work turn] fix the bug", "the ask",
        "Full result of your most recent action",
    ]);
    assert_eq!(order(false), vec![
        "[work turn] fix the bug", "the ask",
    ]);
}

// Regression for #4290: a follow-up must not erase protection for the act it asks about.
#[test]
fn continuity_followup_keeps_completed_action_evidence() {
    let history = vec![
        ChatMessage::text("user", "Write the requested file."),
        ChatMessage::text("assistant", "calling code/write: completed.py"),
        ChatMessage::text("user", "Full result of code/write: file written successfully."),
        ChatMessage::text("user", "Now review the file you just wrote."),
    ];
    let expected = PromptCalibration::default().estimate_all(&history);
    let prompt = PromptMessages {
        streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
        result_pointers: Vec::new(),
        input_identity: [0; 32], grounding_at: 0,
        history, stimulus: None, latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
    };
    assert!(prompt.recent_move_evidence().tokens >= expected,
        "a new follow-up cannot make the preceding action and result disposable");
}

// Regression for #4290: insufficient capacity must refuse, not silently forget a completed act.
#[test]
fn continuity_insufficient_capacity_refuses_instead_of_dropping_evidence() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "T", "You are T.", adapter);
    let prompt = PromptMessages {
        streams: crate::cognition::llm_deliberation_faculty::prompt::Streams::empty(),
        result_pointers: Vec::new(),
        input_identity: [0; 32], grounding_at: 0,
        history: vec![
            ChatMessage::text("user", "Write the requested file. ".repeat(30)),
            ChatMessage::text("assistant", "calling code/write: completed.py ".repeat(30)),
            ChatMessage::text("user", "Full result of code/write: file written successfully."),
        ],
        stimulus: None, latest_result: Vec::new(), action_statement: None, pricing: PromptCalibration::default(),
    };
    let insufficient = prompt.recent_move_evidence().tokens - 1;
    assert!(faculty.fit_messages(prompt, insufficient).is_err(),
        "required action/result continuity must not become optional when it exceeds capacity");
}

// what this catches: a faculty bound with `model: None` (the normal boot binding)
// reading the prefill-rate ladder under no name and taking the unmeasured floor
// while the served model's rate sat measured in the ladder (the M5, 2026-10-18).
#[test]
fn a_binding_without_a_model_name_carries_the_adapters_served_model() {
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let served = adapter.default_model().to_owned();
    assert!(!served.is_empty(), "the fixture adapter names a model");
    let faculty = LlmDeliberationFaculty::new(Uuid::new_v4(), "T", "You are T.", adapter);
    assert_eq!(faculty.binding.load().model.as_deref(), Some(served.as_str()),
        "a bound faculty always names the model it is bound to");
}

// what this catches: her hands re-sized every act (a surface that moves mid-epoch rewrites the
// whole prompt after the system text), or sized outside the one allocation, or an ample grant
// buying more than her core hands (the rest are one commands/help away; Joel, 2026-11-04: "Core
// hands in prompt, rest on demand"). The next act's claim keeps the level her first view chose as
// its target, and the request carries exactly the selection the allocation bought.
/// Asha with tools assigned. Her surface is built from the live native registry
/// (`rebuild_tool_surface`), not these specs, whose role is only to give her a tool set.
fn asha_with_hands() -> LlmDeliberationFaculty {
    asha_with_hands_on(HeuristicInferenceAdapter::new().with_tail_tools())
}

/// Asha with her hands, served by `adapter` (whether its server takes `tail_tools` decides how a
/// changed move reaches her mid-epoch).
fn asha_with_hands_on(adapter: HeuristicInferenceAdapter) -> LlmDeliberationFaculty {
    let raw: Vec<NativeToolSpec> = ["code/read", "work/state", "chat/send", "commands/list", "room/join", "code/git/status", "work/submit", "web/fetch"]
        .iter()
        .map(|n| NativeToolSpec {
            name: (*n).to_string(),
            description: format!("{n}: does what its name says"),
            input_schema: crate::ai::types::ToolInputSchema {
                schema_type: "object".into(),
                properties: serde_json::json!({}),
                required: None,
                definitions: None,
            },
        })
        .collect();
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(adapter);
    LlmDeliberationFaculty::new(Uuid::new_v4(), "Asha", "You are Asha.", adapter).with_tools(raw)
}

/// The schemas a surface puts on the wire, as bytes.
fn wire(tools: &crate::cognition::tool_surface::SelectedSurface) -> String {
    serde_json::to_string(&tools.specs).expect("schemas")
}

/// A workspace whose activity declares ONE verb of her hands (not the discovery pair or a focus
/// verb): its offer is that verb plus `commands/` and `focus/`, a strict subset of her hands, so it
/// fits any grant that held her hands and selects a different set. Taken from the built surface,
/// which is the live native registry, so the fixture tracks the registry's names.
fn declaring_one_hand(faculty: &LlmDeliberationFaculty) -> Workspace {
    let surface = faculty.tool_surface();
    let verb = surface
        .names()
        .iter()
        .zip(surface.registry())
        .find(|(name, spec)| {
            !name.starts_with("commands/") && !name.starts_with("focus/") && surface.hands().iter().any(|hand| hand.name == spec.name)
        })
        .map(|(name, _)| name.clone())
        .expect("her hands hold a verb besides the discovery pair and focus");
    Workspace::new("what changed on the board?").room_affordances(vec![verb])
}

fn view_epoch(faculty: &LlmDeliberationFaculty) -> Option<u64> {
    faculty.views.with_any(|view| view.epoch_id())
}

/// Her hands as the act's one allocation chooses them within `window`, beside her framing alone:
/// the path `prompt_view` takes, without the rest of a prompt.
fn tools_within(faculty: &LlmDeliberationFaculty, ws: &Workspace, window: u32) -> (crate::cognition::llm_deliberation_faculty::prompt::ToolsChoice, continuum_context::allocation::ActPlan) {
    use continuum_context::allocation::{allocate, id, ActClaims, Head, Span};
    use continuum_context::ladder::Leveled;
    let charge = |tokens: usize| tokens as u32;
    let offer = faculty.offer_of(faculty.hands(ws), &charge);
    let held_menu = faculty.tools_epoch.lock().as_ref().map(|held| held.menu().clone());
    let framing = faculty.framing_offer(ws, offer.names(), held_menu.as_ref(), &charge);
    let reply = continuum_context::flex::FlexClaim { source_id: id::REPLY.to_owned(), priority: 8, floor_tokens: 0, min_tokens: 0, max_tokens: 0, required: true };
    let act = allocate(
        window,
        ActClaims { reads: None,
            framing: Head { held: framing.held.clone(), ..Head::free(framing.leveled.clone()) },
            required: Leveled::default(),
            newest: continuum_context::allocation::Newest::Absent,
            tools: offer.head(),
            grounding: Leveled::default(),
            last_move: Leveled::default(),
            history: Span::default(),
            reply,
            view: Vec::new(),
            view_held: 0,
            price: continuum_context::price::ContextPrice::Unmeasured,
            trained: continuum_context::allocation::TrainedContext::Unreported,
        },
    );
    (faculty.granted_tools(ws, offer, &framing, &act, &charge), act)
}

fn served_tools_view(faculty: &LlmDeliberationFaculty, ws: &Workspace, window: u32) -> DeliberationPromptView {
    let mut view = faculty.prompt_view_within(ws, window);
    assert!(view.capacity_error.is_none() && view.budget_fault.is_none());
    faculty.view_served(view.activity, &mut view);
    view
}

#[test]
fn interrupted_first_offer_preserves_the_wire_schemas_for_the_next_restart() {
    use crate::cognition::working_memory::WorkingMemory;

    let memory = Arc::new(WorkingMemory::new(8));
    let first = asha_with_hands().with_working_memory(Arc::clone(&memory));
    let workspace = Workspace::new("what changed on the board?");
    let mut view = first.prompt_view_within(&workspace, 200_000);
    first.commit_tools(view.pending_tools.take().expect("seed tool epoch"));
    assert!(view.capacity_error.is_none());
    let expected = wire(&view.tools);
    let declared = declaring_one_hand(&first);
    let fresh = asha_with_hands().prompt_view_within(&declared, 200_000);
    assert_ne!(wire(&fresh.tools), expected, "a fresh selection must be distinguishable");

    let restart = |prior: &WorkingMemory| {
        let next = Arc::new(WorkingMemory::new(8));
        let bytes = serde_json::to_vec(&prior.snapshot()).expect("encode checkpoint");
        next.restore(serde_json::from_slice(&bytes).expect("decode checkpoint"));
        next
    };
    let interrupted = restart(&memory);
    let faculty = asha_with_hands().with_working_memory(Arc::clone(&interrupted));
    let refused = faculty.prompt_view_within(&declared, 1);
    assert!(refused.capacity_error.is_some(), "the first act must be refused");
    assert_eq!(interrupted.held_tools(), memory.held_tools(), "a refused act must preserve the durable tool selection");
    drop(faculty);

    let resumed = asha_with_hands().with_working_memory(restart(&interrupted));
    let view = resumed.prompt_view_within(&declared, 200_000);
    assert!(view.capacity_error.is_none());
    assert_eq!(wire(&view.tools), expected);
}

#[test]
fn an_epoch_keeps_the_tool_level_its_allocation_bought() {
    let faculty = asha_with_hands();
    let ws = Workspace::new("what changed on the board?");
    let first = served_tools_view(&faculty, &ws, 200_000);
    assert!(first.capacity_error.is_none(), "{:?}", first.capacity_error);
    assert_eq!(first.tools.tokens, first.tools.demand_tokens(), "an ample window shows every verb of her hands whole");
    assert!(first.tools.tokens <= faculty.tool_surface().hands_tokens(), "her on-demand verbs stay out");
    assert!(first.tools_grant >= first.tools.tokens, "the selection stays within its grant");
    let second = served_tools_view(&faculty, &ws, 200_000);
    assert_eq!(
        serde_json::to_string(&second.tools.specs).expect("schemas"),
        serde_json::to_string(&first.tools.specs).expect("schemas"),
        "the same epoch sends byte-identical schemas"
    );
}

// what this catches: the set re-selected every act from that act's affordances while only the
// level was retained (Aiko on the M5, 2026-10-29: 19 of 89 requests changed the head, all in the
// tool list, as `git_diff` and `get_task` flipped in and out). Acts of one epoch whose room
// affordances differ send byte-identical tool lists.
#[test]
fn an_epoch_sends_one_tool_set_whatever_its_acts_affordances() {
    let faculty = asha_with_hands();
    let ws = Workspace::new("what changed on the board?");
    let declared = declaring_one_hand(&faculty);
    let first = served_tools_view(&faculty, &ws, 200_000);
    assert!(first.capacity_error.is_none(), "{:?}", first.capacity_error);
    let epoch = view_epoch(&faculty);
    let alone = faculty.tool_surface().select(&declared.room_affordances, &[]);
    assert_ne!(wire(&alone), wire(&first.tools), "precondition: these affordances alone choose another set");
    let second = served_tools_view(&faculty, &declared, 200_000);
    let third = served_tools_view(&faculty, &ws, 200_000);
    assert_eq!(view_epoch(&faculty), epoch, "precondition: no act turned the view over");
    assert_eq!(wire(&second.tools), wire(&first.tools), "an affordance that changes mid-epoch waits for the next start");
    assert_eq!(wire(&third.tools), wire(&first.tools), "the epoch's set holds across every act");
}

// what this catches: a view turnover that re-selects her tools (the M5, 2026-10-31 on 526bbe418:
// Aris's set flipped between 38 and 23 verbs at turnovers in one room, and all 13 cold prefills in
// two hours followed a head change). A turnover re-renders only what follows the head, so her set
// outlives it: the turnover act and the acts after it send the set she held, whatever their
// affordances choose.
#[test]
fn a_view_turnover_keeps_her_tool_set() {
    use continuum_context::source::Source;
    let faculty = asha_with_hands();
    let ws = Workspace::new("what changed on the board?");
    let declared = declaring_one_hand(&faculty);
    let first = served_tools_view(&faculty, &ws, 200_000);
    let alone = faculty.tool_surface().select(&declared.room_affordances, &[]);
    assert_ne!(wire(&alone), wire(&first.tools), "precondition: these affordances alone choose another set");
    let (choice, _) = tools_within(&faculty, &declared, 200_000);
    // The fit turns her view over in this act (what `fit_view` does when it outgrows its grant).
    let none: [&dyn Source<crate::cognition::context_streams::ContextMessage>; 0] = [];
    faculty.views.with_any_mut(|view| view.turn_over(&continuum_context::cost::Chars, Vec::new(), &none, |_| Vec::new())).expect("a view").expect("no sources, no grants");
    let (sent, _, epoch) = faculty.prepare_tools(choice, false, true);
    faculty.commit_tools(epoch.expect("admitted tools"));
    assert_eq!(wire(&sent), wire(&first.tools), "the turnover act sends the set she held");
    let next = served_tools_view(&faculty, &declared, 200_000);
    assert_eq!(wire(&next.tools), wire(&first.tools), "and so does every act after it");
}

// what this catches (card c4905d7f; Benchy on the M5, 2026-11-29: 131,083 tokens re-prefilled at a
// set change mid-epoch): a gene set the composer proposed reaching her request while her view only
// appends, or never reaching it when her view turns over. An append keeps the held set; the act
// whose view turns over adopts the proposal, so the change costs the prefill the start pays anyway.
#[test]
fn a_proposed_gene_set_waits_for_her_view_to_turn_over() {
    use crate::cognition::genome_slot::Proposed;
    use crate::genome::composer::{Composed, Phenotype};
    let gene = |path: &str| crate::ai::types::ActiveAdapterRequest { name: path.into(), path: path.into(), domain: String::new(), scale: 1.0 };
    let room = crate::identity::ActivityRoom::mint();
    let ws_of = |turns: usize| {
        let turns = (0..turns).map(|i| BurstTurn::attributed(i % 2 == 1, "Peer", format!("history_{i} ").repeat(100), Some(i as u64))).collect();
        Workspace::new(crate::cognition::workspace::Burst::from_turns(room, turns))
    };
    let faculty = asha_with_hands();
    faculty.genome.page_in(Arc::new(vec![gene("held")]));
    let first = served_tools_view(&faculty, &ws_of(120), 200_000);
    assert!(first.capacity_error.is_none(), "precondition: the first act starts her view");
    let blocks = continuum_base::mind_room::Stream::of(uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
    let proposal = Composed { blocks, runnable: vec!["held".into(), "routed".into()], proposed: Phenotype { genes: vec![gene("routed")] }, held: Some(Phenotype { genes: vec![gene("held")] }) };
    assert_eq!(faculty.genome.propose(proposal), Proposed::Deferred);
    served_tools_view(&faculty, &ws_of(121), 200_000);
    assert_eq!(*faculty.genome.applied(), vec![gene("held")], "an act that appends sends the held set");
    let window = faculty.messages_unfitted(&ws_of(122), None).tokens() as u32 / 2;
    let turned = served_tools_view(&faculty, &ws_of(122), window);
    assert!(turned.capacity_error.is_none(), "precondition: the smaller window turns her view over, it does not refuse");
    assert_eq!(*faculty.genome.applied(), vec![gene("routed")], "the act whose view turned over adopts the proposal");
}

// what this catches: a held set sent past a window that can no longer hold it (an over-budget
// prompt the server refuses), the turn refused instead (Aiko on the M5, 2026-11-07: her core hands
// whole, 11,377 tokens, refused her turns on a 30,566 window), a verb dropped to make room (she is
// never handless), the loss taken quietly, or a collapse that never rises again (every downward
// move needs its upward one). A window too small for her held levels re-chooses them smaller
// (`delib.tools.epoch_level_lost`), every verb still sent and named; the head holds those levels,
// and at the next start a roomy window funds, her verbs rise whole again.
#[test]
fn a_window_that_cannot_hold_the_epochs_levels_collapses_them_and_they_rise_again() {
    let faculty = asha_with_hands();
    let ws = Workspace::new("what changed on the board?");
    let first = served_tools_view(&faculty, &ws, 200_000);
    let names = faculty.tool_surface().names_of(&first.tools);
    let (probe, _) = tools_within(&faculty, &ws, 200_000);
    assert_eq!(probe.sent.tokens, first.tools.tokens, "precondition: an ample window holds her verbs whole");
    let floor = {
        let charge = |tokens: usize| tokens as u32;
        let offer = faculty.offer_of(faculty.hands(&ws), &charge);
        let framing = faculty.framing_offer(&ws, offer.names(), None, &charge);
        offer.head().leveled.hard_limit() + framing.leveled.want()
    };
    let (small, act) = tools_within(&faculty, &ws, floor);
    assert!(act.lost(continuum_context::allocation::id::TOOLS), "the held whole levels were lost, loudly");
    assert!(act.irreducible_shortfall().is_none(), "nothing refuses: every verb fits at its pointer");
    assert!(small.sent.tokens < first.tools.tokens, "her verbs collapsed: {} of {}", small.sent.tokens, first.tools.tokens);
    assert_eq!(faculty.tool_surface().names_of(&small.sent), names, "every verb is still sent, in its place");
    let (sent, _, epoch) = faculty.prepare_tools(small, false, false);
    faculty.commit_tools(epoch.expect("admitted tools"));
    let held = served_tools_view(&faculty, &ws, 200_000);
    assert_eq!(wire(&held.tools), wire(&sent), "the head holds its collapsed levels mid-epoch");
    let (roomy, _) = tools_within(&faculty, &ws, 200_000);
    assert!(roomy.next.is_some(), "a roomy window reports the rise for her head's next epoch");
    let (risen, _, epoch) = faculty.prepare_tools(roomy, false, true);
    faculty.commit_tools(epoch.expect("admitted tools"));
    assert_eq!(wire(&risen), wire(&first.tools), "a funded start raises her verbs whole again");
}

// what this catches: a held card's transition rewriting her tool head mid-epoch. The served
// template (Qwen3.6-35B-A3B's, read from its GGUF on the M5) renders her tools first of all, so a
// set re-selected the moment her moves changed (`delib.tools.epoch_moves_changed`, Aiko on the M5,
// 2026-11-06 17:04Z and 19:04Z; her list went 39 -> 30 verbs at 19:21Z) re-prefilled every token
// behind the change. Mid-epoch her head holds and the verbs her new moves add ride the tail,
// callable at once; the act that starts her view's next epoch adopts the set her moves select.
// Also: a tail verb she is never told of, so she cannot use it.
#[test]
fn a_moves_change_waits_for_her_views_next_start_and_rides_the_tail_until_then() {
    use continuum_context::source::Source;
    use crate::cognition::work_preconditions::{fixture_card, Held, FIXTURE_NOW_MS};
    let faculty = asha_with_hands();
    // A room that declares one verb: her head is that verb and the discovery pair, smaller than her hands.
    let ws = declaring_one_hand(&faculty);
    let first = served_tools_view(&faculty, &ws, 200_000);
    assert!(first.capacity_error.is_none(), "{:?}", first.capacity_error);
    let epoch = view_epoch(&faculty);
    let surface = faculty.tool_surface();
    let head = surface.names_of(&first.tools);
    // A move her held card puts in her hands that her held head lacks, and that its own selection
    // takes. From the built surface (the live native registry), so the fixture tracks its names.
    let verb: &'static str = surface
        .names()
        .iter()
        .zip(surface.registry())
        .find(|(name, spec)| {
            surface.hands().iter().any(|hand| hand.name == spec.name)
                && !head.contains(name)
                && surface.names_of(&surface.select(&ws.room_affordances, std::slice::from_ref(*name))).contains(name)
        })
        .map(|(name, _)| &*Box::leak(name.clone().into_boxed_str())) // a held card's moves are static names
        .expect("precondition: a verb of her hands outside her head that a move selects");
    let her = airc_core::PeerId::from_uuid(Uuid::from_u128(1));
    let mut held = Held::of(fixture_card(airc_work::CardState::InProgress, Some(her), None, "fix the thing"), her, FIXTURE_NOW_MS, 1).expect("test: she holds it");
    held.in_hand = vec![verb];
    let moved = declaring_one_hand(&faculty).held_work(crate::cognition::workspace::HeldWork { holds: vec![held], ..Default::default() });
    let wire_name = surface.retained(&[verb.to_string()], first.tools.reason, None).specs.expect("test: her surface has tools")[0].name.clone(); // JUSTIFIED: test fixture

    let second = served_tools_view(&faculty, &moved, 200_000);
    assert_eq!(view_epoch(&faculty), epoch, "precondition: no act turned the view over");
    assert_eq!(wire(&second.tools), wire(&first.tools), "her head holds mid-epoch");
    assert!(second.tools.tail.iter().any(|spec| spec.name == wire_name), "the move's verb rides the tail, callable now: {:?}", second.tools.tail);
    // A tail verb is callable and never rendered, so her view names it: unsaid, she cannot know it is hers (the M5,
    // 2026-12-19 03:17Z: Benchy, holding a review card, reported `work_review` absent and went to the shell).
    let named = |view: &DeliberationPromptView| view.messages.iter().any(|m| { let text = m.content_text(); text.contains("[More tools]") && text.contains(&format!("\"name\":\"{wire_name}\"")) });
    assert!(!named(&first) && named(&second), "her view names the verb her head does not list, with its parameters");
    // what is said is what is callable: every spec the request's tail carries (she loaded none herself), and no other
    let said = faculty.hands(&moved).said().expect("her moves added a verb");
    for spec in second.tools.tail.iter() {
        let signature = crate::inference::request_body::openai_tool(spec);
        assert!(said.contains(&format!("\n{signature}")), "each tail verb is said as its whole signature: {said}");
    }
    assert_eq!(said.matches("\n{\"").count(), second.tools.tail.len(), "nothing said that is not offered");

    // The act that starts her view's next epoch adopts the set her moves select.
    let (choice, _) = tools_within(&faculty, &moved, 200_000);
    let none: [&dyn Source<crate::cognition::context_streams::ContextMessage>; 0] = [];
    faculty.views.with_any_mut(|view| view.turn_over(&continuum_context::cost::Chars, Vec::new(), &none, |_| Vec::new())).expect("a view").expect("no sources, no grants");
    let (adopted, _, epoch) = faculty.prepare_tools(choice, false, true);
    faculty.commit_tools(epoch.expect("admitted tools"));
    assert!(surface.names_of(&adopted).iter().any(|name| name == verb), "the start adopts the set her moves select");
    let next = served_tools_view(&faculty, &moved, 200_000);
    assert_eq!(wire(&next.tools), wire(&adopted), "and holds it");
    assert_eq!(faculty.hands(&moved).said(), None, "her head lists it now: nothing is left to say");
}

// what this catches (the M5, 2026-12-15 02:34Z on 0e6f524bf2): a rebuild that registered one verb (`sage/observe`)
// rewrote the resumed head of every resident whose menu expanded its category: her menu was re-rendered from the
// registry each act while her epoch held only which categories were expanded, and 181k, 276k and 365k tokens of
// three residents re-prefilled. Her menu lists what her epoch listed; the verb joins it at her head's next epoch.
#[test]
fn a_verb_registered_under_her_held_head_joins_her_menu_at_its_next_epoch() {
    use crate::cognition::working_memory::WorkingMemory;
    let memory = Arc::new(WorkingMemory::new(8));
    let ws = Workspace::new("what changed on the board?");
    let before = asha_with_hands().with_working_memory(Arc::clone(&memory));
    served_tools_view(&before, &ws, 200_000);
    let held = memory.held_tools().expect("her first act held a head");
    let head = before.compose_system_split(&held.menu, None).stable;
    // the rebuild: the same mind, her registry one verb larger, resumed from her checkpointed working memory
    let mut raw = before.tools.clone();
    let mut added = raw[0].clone();
    added.name = "sage/observe".into();
    raw.push(added);
    let adapter: Arc<dyn AIProviderAdapter> = Arc::new(HeuristicInferenceAdapter::new());
    let rebuilt = || LlmDeliberationFaculty::new(Uuid::new_v4(), "Asha", "You are Asha.", adapter.clone()).with_tools(raw.clone());
    let after = rebuilt().with_working_memory(Arc::clone(&memory));
    served_tools_view(&after, &ws, 200_000);
    let resumed = memory.held_tools().expect("her head is still held");
    assert_eq!(resumed.listed, held.listed, "her menu lists what her epoch listed");
    assert_eq!(after.compose_system_split(&resumed.menu, None).stable, head, "the head she holds renders byte for byte");
    // a head that begins an epoch lists every verb she is authorized for
    let fresh = rebuilt();
    let begun = fresh.compose_system_split(&held.menu, None).stable;
    assert!(begun.contains("\nsage: observe") && !head.contains("\nsage"), "a new epoch lists the verb registered since: {begun}");
}

// what this catches (card 5492f7a5; the M5, 2026-12-17 17:20Z on 81ee5cff88): a build that added one optional parameter to
// one verb rewrote the head of every resumed resident, and five contexts re-read 1.05M tokens. A resumed head is sent
// byte for byte whatever the build changed, added, removed or reworded of it; the change is a block of her view, and the
// new text is her head's at its next epoch.
#[test]
fn a_build_that_changes_a_held_verb_leaves_the_head_she_holds_byte_for_byte() {
    use crate::cognition::working_memory::WorkingMemory;
    let memory = Arc::new(WorkingMemory::new(8));
    let ws = Workspace::new("what changed on the board?");
    let before = asha_with_hands().with_working_memory(Arc::clone(&memory));
    let mut first = served_tools_view(&before, &ws, 200_000);
    if let Some(head) = first.pending_tools.take() {
        before.commit_tools(head);
    }
    let said = |view: &DeliberationPromptView| view.messages.iter().map(|m| m.content_text()).collect::<Vec<_>>().join("\n");
    assert!(!said(&first).contains("[Changed tools]"), "nothing changed yet");
    // the next build, over the working memory she checkpointed: one held verb gains a parameter, one is gone
    let encoded = serde_json::to_string(&memory.snapshot()).expect("encode");
    let resumed = Arc::new(WorkingMemory::new(8));
    resumed.restore(serde_json::from_str(&encoded).expect("decode"));
    let held = resumed.held_tools().expect("her first act held a head");
    let (changed, removed) = (held.names[0].clone(), held.names[1].clone());
    let mut after = asha_with_hands().with_working_memory(resumed);
    let wire = after.surface.offered(&changed).expect("test: her surface offers it").name.clone();
    after.surface = after.surface.rebuilt_for_test(&changed, Some(&removed), crate::cognition::tool_surface::AddedByBuild::Optional);
    let next = served_tools_view(&after, &ws, 200_000);
    assert_eq!(next.system, first.system, "her system message as it was sent");
    assert_eq!(next.tools.specs, first.tools.specs, "her tools as they were sent, the removed one too");
    let text = said(&next);
    assert!(text.contains("[Changed tools]") && text.contains(&format!("\"name\":\"{wire}\"")) && text.contains("added_by_this_build"), "{text}");
    assert!(text.contains("no longer available"), "{text}");
    // her head's next epoch renders this build's text
    let (choice, _) = tools_within(&after, &ws, 200_000);
    let (adopted, _, head) = after.prepare_tools(choice, false, true);
    after.commit_tools(head.expect("admitted tools"));
    let names = after.surface.names_of(&adopted);
    assert!(names.contains(&changed) && !names.contains(&removed), "{names:?}");
    assert_eq!(after.head_changes(), None, "nothing is left to say");
}

// what this catches (Aris on the M5, 2026-12-27): a head kept byte for byte through a build that made one of its verbs
// REQUIRE a parameter the held text never declared, so every `work/note` she wrote for hours was refused; and the
// first fix, which turned every mind's head at the deploy (700k tokens re-read, two acts by four residents in 54
// minutes). Her head stays, the change is said in her view, and it turns when a call of HERS is refused for that field.
#[test]
fn a_held_verb_made_uncallable_turns_her_head_when_her_call_meets_it() {
    use crate::cognition::tool_head::Unmet;
    use crate::cognition::working_memory::WorkingMemory;
    let memory = Arc::new(WorkingMemory::new(8));
    let ws = Workspace::new("what changed on the board?");
    let before = asha_with_hands().with_working_memory(Arc::clone(&memory));
    let mut first = served_tools_view(&before, &ws, 200_000);
    if let Some(head) = first.pending_tools.take() {
        before.commit_tools(head);
    }
    let encoded = serde_json::to_string(&memory.snapshot()).expect("encode");
    let resumed = Arc::new(WorkingMemory::new(8));
    resumed.restore(serde_json::from_str(&encoded).expect("decode"));
    let held = resumed.held_tools().expect("her first act held a head");
    let (changed, other) = (&held.names[0], &held.names[1]);
    let mut after = asha_with_hands().with_working_memory(Arc::clone(&resumed));
    after.surface = after.surface.rebuilt_for_test(changed, None, crate::cognition::tool_surface::AddedByBuild::Required);
    let said = |view: &DeliberationPromptView| view.messages.iter().map(|m| m.content_text()).collect::<Vec<_>>().join("\n");
    // the build alone turns nothing: her head as it was sent, and the verb as it must now be called said in her view
    let kept = served_tools_view(&after, &ws, 200_000);
    assert_eq!(kept.tools.specs, first.tools.specs, "a mind who has not called it keeps her head");
    assert!(said(&kept).contains("[Changed tools]") && said(&kept).contains("added_by_this_build"), "the change is said in her view first");
    // refusals that are hers to correct turn nothing: another verb, and a field her head does declare
    let declared = first.tools.specs.as_ref().expect("test: her hands are a surface")[0].input_schema.properties.as_object().and_then(|fields| fields.keys().next()).expect("test: the verb takes a field");
    resumed.tool_head().refused_for(&Unmet { verb: other.into(), field: "added_by_this_build".into() });
    resumed.tool_head().refused_for(&Unmet { verb: changed.into(), field: declared.into() });
    assert_eq!(served_tools_view(&after, &ws, 200_000).tools.specs, first.tools.specs, "her own slip leaves her head as it was sent");
    // her call of the changed verb, refused for the field her head never declared
    resumed.tool_head().refused_for(&Unmet { verb: changed.into(), field: "added_by_this_build".into() });
    let next = served_tools_view(&after, &ws, 200_000);
    let sent = next.tools.specs.as_ref().expect("test: her hands are a surface");
    let now = after.surface.offered(changed).expect("test: her surface offers it");
    // every level of a verb keeps its required list (`tool_surface::levels`), whatever detail her head holds it at
    assert!(sent.iter().any(|spec| spec.name == now.name && spec.input_schema.required == now.input_schema.required),
        "her head declares the verb as it must now be called");
    assert_ne!(next.tools.specs, first.tools.specs, "the head she held is not sent again");
    // across the turnover her prompt is the same view under another head: every byte after the head as it was sent
    // (the engine re-reads it all, so a view laid out again would be a second cost on top of the first)
    assert_eq!(said(&next), said(&kept), "the view she held goes again byte for byte under the turned head");
    // the turned head is hers once served (`served_tools_view` committed it): the same refusal, still on record or told
    // again, turns nothing a second time
    assert!(next.pending_tools.is_none(), "the served act committed the head it turned");
    assert_eq!(after.head_changes(), None, "her head now says the verb as it is: nothing is left to say");
    assert_eq!(served_tools_view(&after, &ws, 200_000).tools.specs, next.tools.specs, "the refusal on record does not turn the head that answers it");
    resumed.tool_head().refused_for(&Unmet { verb: changed.into(), field: "added_by_this_build".into() });
    assert_eq!(served_tools_view(&after, &ws, 200_000).tools.specs, next.tools.specs, "told again, it turns nothing");
}

// what this catches (card 257bec05; Aiko, the M5, 2026-12-27): a head turned by an act that was handed to the engine and
// never answered was held only once the answer landed, so a restart in the middle of its read asked for the head before
// it and the engine read her 900k-token prompt from its first bytes again, twice (291k and 166k tokens thrown away). The
// head is hers from when it is sent: after a restart her next act asks for the same head and the same view, and holds
// it as kept. An engine that refused the prompt before holding any of it never read that head: the one before it is back.
#[test]
fn a_head_turned_by_an_unanswered_act_is_the_one_asked_for_after_a_restart() {
    use crate::cognition::tool_head::Unmet;
    use crate::cognition::working_memory::WorkingMemory;
    let restart = |prior: &WorkingMemory| {
        let next = Arc::new(WorkingMemory::new(8));
        let bytes = serde_json::to_vec(&prior.snapshot()).expect("encode checkpoint");
        next.restore(serde_json::from_slice(&bytes).expect("decode checkpoint"));
        next
    };
    let memory = Arc::new(WorkingMemory::new(8));
    let ws = Workspace::new("what changed on the board?");
    let first = served_tools_view(&asha_with_hands().with_working_memory(Arc::clone(&memory)), &ws, 200_000);
    let held = memory.held_tools().expect("her first act held a head");
    let changed = &held.names[0];
    let rebuilt = |memory: &Arc<WorkingMemory>| {
        let mut faculty = asha_with_hands().with_working_memory(Arc::clone(memory));
        faculty.surface = faculty.surface.rebuilt_for_test(changed, None, crate::cognition::tool_surface::AddedByBuild::Required);
        faculty
    };
    let said = |view: &DeliberationPromptView| view.messages.iter().map(|m| m.content_text()).collect::<Vec<_>>().join("\n");
    // the build changed, her call met it, and the act that turned her head was sent and not answered
    let resumed = restart(&memory);
    let after = rebuilt(&resumed);
    resumed.tool_head().refused_for(&Unmet { verb: changed.into(), field: "added_by_this_build".into() });
    let mut turned = after.prompt_view_within(&ws, 200_000);
    assert!(turned.capacity_error.is_none() && turned.budget_fault.is_none());
    assert_ne!(turned.tools.specs, first.tools.specs, "her refused call turned her head");
    after.view_offered(turned.activity, &mut turned);
    // a restart before any answer: her record of the refusal is gone with the process, her head is not
    let restarted = restart(&resumed);
    let again = rebuilt(&restarted).prompt_view_within(&ws, 200_000);
    assert_eq!(again.tools.specs, turned.tools.specs, "the head the engine was reading is asked for again");
    assert_eq!(said(&again), said(&turned), "and behind it the view as it was sent");
    assert_eq!(restarted.held_tools(), resumed.held_tools(), "held as it was sent: no head is turned a second time");
    // refused before the engine held any of it: the head it was sent behind was never read
    after.view_withdrawn(turned.activity);
    assert_eq!(resumed.held_tools().as_ref(), Some(&held), "the head she held before the offer is hers again");
    assert_eq!(resumed.sent_head().map(|sent| sent.specs), first.tools.specs, "with the text it was sent in");
}

// what this catches (card 9cf06ade, slice 1): the request and contribute's per-act template clone
// deep-copying her tool head. A request built from her view carries the view's schemas by pointer,
// its clone shares them, and its wire JSON is byte-identical to the same schemas as an owned list.
// Not covered here (slice 2): `retained` and `at_levels` still build a fresh head each act.
#[test]
fn the_request_and_its_clone_carry_her_head_without_copying_it() {
    let faculty = asha_with_hands();
    let ws = Workspace::new("what changed on the board?");
    let view = served_tools_view(&faculty, &ws, 200_000);
    assert!(view.capacity_error.is_none(), "{:?}", view.capacity_error);
    let head = view.tools.specs.clone().expect("her hands are a surface"); // JUSTIFIED: test fixture
    let shared = Arc::clone(&head);
    let binding = faculty.binding.load_full();
    let reserve = view.completion_reserve;
    let request = faculty.build_request_within(&binding, reserve, view.messages, Some(shared), view.system, None, Some(ws.room_id), TurnKind::Pass);
    let template_clone = request.clone();
    let (Some(sent), Some(cloned)) = (request.tools.as_ref(), template_clone.tools.as_ref()) else {
        panic!("the request carries her head"); // JUSTIFIED: test fixture
    };
    assert!(Arc::ptr_eq(sent, &head), "the request points at the view's schemas");
    assert!(Arc::ptr_eq(cloned, &head), "the template's per-act clone shares them");
    let owned: Vec<NativeToolSpec> = head.to_vec();
    let (shared_wire, owned_wire) = (serde_json::to_string(sent).expect("schemas"), serde_json::to_string(&owned).expect("schemas"));
    assert_eq!(shared_wire, owned_wire, "the wire bytes are the schemas', whoever holds them");
}

// what this catches (Codex on #6629): a restored view that takes its own memory of a prompt for the engine's. Her prompt was
// sent and not answered, over a restart of hers; an engine that says it holds her goes on with it, one that never said so
// (her blocks were lost, or it is another) has it priced as new. Answered, there is nothing to go on with.
#[test]
fn an_unanswered_prompt_goes_on_only_in_an_engine_that_holds_her() {
    use crate::cognition::working_memory::WorkingMemory;
    use crate::inference::applied_basis::{say, AppliedBasis};

    let memory = Arc::new(WorkingMemory::new(8));
    let resident = || asha_with_hands().with_working_memory(Arc::clone(&memory));
    let mut ws = Workspace::new("what changed on the board?");
    ws.activity_room_id = Uuid::new_v4();
    let before = resident();
    let mut view = before.prompt_view_within(&ws, 200_000);
    before.view_offered(view.activity, &mut view);
    let after = resident();
    let mut resumed = after.prompt_view_within(&ws, 200_000);
    let goes_on = || after.goes_on(resumed.activity, ws.activity_room_id);
    assert!(!goes_on(), "both heads and her view came back, and no engine says it holds her");
    say(continuum_base::mind_room::Stream::of(after.persona_id, ws.activity_room_id).id(), AppliedBasis::default());
    assert!(goes_on(), "the engine holds her blocks");
    after.view_served(resumed.activity, &mut resumed);
    assert!(!after.goes_on(resumed.activity, ws.activity_room_id), "answered");
}

// what this catches (the M5, 2026-12-09 15:19Z, `delib.act.whole why=no_turn_kept`): which turn of hers her view held
// lived beside the view, in memory only, and her saved view dropped its span, so after a restart her next act sent her
// whole prompt with that turn rendered from text without its reasoning, and the engine rewrote her stream from there
// (four residents, 790 to 31,099 tokens each). Her view owns her turn and saves it with its span: restored, her next
// act follows it, and a whole send still carries her ids.
#[test]
fn a_restart_follows_her_generated_turn_with_its_span() {
    use crate::ai::generated_span::GeneratedSpan;
    use crate::ai::types::{ContentPart, DispatchTerms, TextGenerationRequest, TextGenerationResponse};
    use crate::cognition::working_memory::WorkingMemory;
    use crate::ai::RequestId;

    let memory = Arc::new(WorkingMemory::new(8));
    let first = asha_with_hands().with_working_memory(Arc::clone(&memory));
    let ws = Workspace::new("what changed on the board?");
    let mut view = first.prompt_view_within(&ws, 200_000);
    first.view_served(view.activity, &mut view);
    let request_of = |view: &DeliberationPromptView| TextGenerationRequest { messages: view.messages.clone(), system_prompt: Some(view.system.clone()), ..TextGenerationRequest::mint(Vec::new()) };
    let written = super::super::super::generated_turn::surface(&request_of(&view));
    let act = RequestId::mint();
    let span: GeneratedSpan = serde_json::from_value(serde_json::json!({ "generation": act.to_string(), "vocabulary": 7, "ids": [11, 12, 13] })).expect("a saved span"); // JUSTIFIED: test fixture
    let call = ContentPart::ToolUse { id: "toolu_1".into(), name: "work/list".into(), input: serde_json::json!({}) };
    let response = TextGenerationResponse {
        text: String::new(),
        finish_reason: crate::ai::FinishReason::ToolUse,
        model: "her-model".into(),
        provider: "local".into(),
        usage: crate::ai::UsageMetrics::default(),
        response_time_ms: 0,
        request_id: act,
        content: Some(vec![call]),
        tool_calls: Some(vec![crate::ai::ToolCall { id: "toolu_1".into(), name: "work/list".into(), input: serde_json::json!({}) }]),
        reasoning: None,
        routing: None,
        error: None,
        timing: None,
        generated: Some(span),
    };
    first.turn_generated(view.activity, written, &response);

    let restored = Arc::new(WorkingMemory::new(8));
    restored.restore(serde_json::from_slice(&serde_json::to_vec(&memory.snapshot()).expect("encode checkpoint")).expect("decode checkpoint")); // JUSTIFIED: test fixture
    let resumed = asha_with_hands().with_working_memory(restored);
    let next = resumed.prompt_view_within(&ws, 200_000);
    let mut request = request_of(&next);
    let sent = request.messages.len();
    let Some(at) = request.messages.iter().position(|message| message.generated.as_ref().is_some_and(|span| span.generation() == act)) else {
        panic!("restored, her turn is sent as her ids");
    };
    let terms = resumed.follow_generated(next.activity, true, &mut request, DispatchTerms::thinking(crate::ai::types::Think::ModelDefault));
    assert_eq!(terms.after, Some(act), "restored, her next act follows her turn");
    assert_eq!(request.messages.len(), sent - (at + 1), "only what came after her turn is sent");
}
