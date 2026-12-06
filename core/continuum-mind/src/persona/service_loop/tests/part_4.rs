#![cfg(test)]
use super::*;

    /// A Claimed card in `owner`'s hands — the minimal held-work fact.
    pub(super) fn held_card(owner: Uuid) -> airc_lib::WorkCard {
        airc_lib::WorkCard {
            card_id: airc_lib::WorkCardId::new(),
            repo: airc_lib::RepoId::new("acme/continuum").expect("valid repo id"), // test: a literal valid repo id
            title: "a held work card".to_string(),
            body: None,
            priority: airc_lib::Priority::P1,
            lane_id: None,
            state: airc_lib::CardState::Claimed,
            owner: Some(crate::identity::PeerId::from_uuid(owner)),
            claim_provenance: None,
            claim_id: None,
            claim_expires_at_ms: None,
            last_heartbeat_at_ms: None,
            pull_request: None,
            created_by: airc_core::PeerId::new(),
            created_at_ms: 1_000_000,
            updated_at_ms: 1_000_000,
            reviews: None,
            submissions: Vec::new(),
            last_submission_rejection: None,
        }
    }

    // what this catches (moved from cognition::handoff when the card bind moved up, mind split
    // step 7): a card whose hands cannot be bound must not clear the handoff's bound card.
    #[tokio::test]
    async fn a_failed_bind_keeps_the_bound_card_in_the_handoff() {
        use crate::cognition::handoff::{compose, note_held, note_unbound, TornBy};
        let me = Uuid::from_u128(1_073);
        let current = held_card(me);
        note_held(me, None, &current, 1_850);
        let cycle = crate::cognition::workspace_cycle::WorkspaceCycle::new(
            vec![],
            Arc::new(crate::cognition::workspace::SalienceArbiter),
        );
        let mut unavailable = current.clone();
        unavailable.card_id = airc_lib::WorkCardId::new();
        let turn = crate::persona::card_hands::bind_card(&cycle, me, &unavailable).await;
        assert!(turn.hands.is_none(), "no checkout/hands can be bound by this fixture");
        let root = std::path::Path::new("current-checkout");
        let bound = compose(me, TornBy::Periodic, Some(root), None, 1_875).expect("bound").card;
        assert_eq!(bound, Some(current));
        note_unbound(me);
    }

// Actual wake selection stays reachable while original capacity custody waits;
// neither a new directed input nor Stop is hidden behind the retry timer.
#[tokio::test(start_paused = true)]
async fn capacity_park_keeps_new_input_and_stop_reachable() {
    use crate::cognition::act_observe::SettleStep;
    use crate::cognition::workspace::{PromptCapacityError, TurnAttention};
    use crate::persona::wake_backlog::PendingInput;
    let ctx = hosted_with_heuristic(Uuid::new_v4());
    let original = IncomingMessage { said_from: None,
        event_id: Uuid::new_v4(),
        lamport: 1,
        peer_id: Uuid::new_v4(),
        room_id: Uuid::new_v4(),
        text: "original required payload".into(),
        work: None,
        media: Vec::new(),
    };
    let mut newer = original.clone();
    newer.event_id = Uuid::new_v4();
    newer.text = "new directed input".into();
    let engram = Some(Uuid::new_v4());
    let mut pending = PendingInput::default();
    pending.settle(
        &original,
        engram,
        TurnAttention::HumanOpportunity,
        &SettleStep::CapacityRefused {
            error: PromptCapacityError {
                required_tokens: 8192,
                budget_tokens: 4096,
            }
            .into(),
            replay_input: true,
        },
    );
    let mut conversation =
        ScriptedConversation::new().with_events(vec![Ok(Some(newer.clone())), Ok(None)]);
    conversation.prime().await.unwrap();
    let mut outcome = ServeOutcome::default();
    let mut mind = MindWakeState::default();
    let opts = ServeOptions::default();
    let (wake, _) = await_wake(
        &ctx,
        &mut conversation,
        &mut outcome,
        &opts,
        &pending,
        &mut mind,
    )
    .await;
    assert!(matches!(wake, Wake::Msg(m) if m == newer));
    let (wake, _) = await_wake(
        &ctx,
        &mut conversation,
        &mut outcome,
        &opts,
        &pending,
        &mut mind,
    )
    .await;
    assert!(matches!(wake, Wake::Stop));
    assert_eq!(pending.message(), Some(&original));
    assert_eq!(pending.wake_engram_for(&original), engram);
}

// Board-only attention is perceived before trigger selection, even when it is
// not chat that would earn a turn. The existing custody owner carries readiness.
#[tokio::test(start_paused = true)]
async fn capacity_park_observes_semantic_board_change_before_trigger_filter() {
    use crate::cognition::act_observe::SettleStep;
    use crate::cognition::workspace::{PromptCapacityError, TurnAttention};
    use crate::persona::wake_backlog::PendingInput;
    use crate::cognition::conversation::seen_ids::SeenIds;
    let ctx = hosted_with_heuristic(Uuid::new_v4());
    let room = Uuid::new_v4();
    let original = IncomingMessage { said_from: None,
        event_id: Uuid::new_v4(), lamport: 1, peer_id: Uuid::new_v4(), room_id: room,
        text: "retained required input".into(), work: None, media: Vec::new(),
    };
    let refusal = SettleStep::CapacityRefused {
        error: PromptCapacityError { required_tokens: 8192, budget_tokens: 4096 }.into(),
        replay_input: true,
    };
    let mut pending = PendingInput::default();
    let engram = Some(Uuid::new_v4());
    let mut conversation = ScriptedConversation::new();
    conversation.prime().await.unwrap();
    let mut outcome = ServeOutcome::default();
    let mut seen = SeenIds::new(256);
    let mut water = 0;
    let card = Uuid::new_v4();
    use crate::cognition::conversation::room_event::RoomWork;
    let state = |state| RoomWork::StateChanged { card_id: card, state, by: original.peer_id };
    let submission = |id| RoomWork::Submitted {
        card_id: card, publisher: original.peer_id, submission: Some(id),
    };
    let first_submission = Uuid::new_v4();
    for (work, changed) in [
        (state(airc_work::CardState::Open), true),
        (state(airc_work::CardState::Open), false),
        (state(airc_work::CardState::Claimed), true),
        (state(airc_work::CardState::Open), true),
        (submission(first_submission), true),
        (submission(first_submission), false),
        (submission(Uuid::new_v4()), true),
    ] {
        pending.settle(&original, engram, TurnAttention::HumanOpportunity, &refusal);
        pending.settle_self(room, &refusal);
        let board = IncomingMessage { said_from: None,
            event_id: Uuid::new_v4(), lamport: water + 1, peer_id: original.peer_id,
            room_id: room, text: String::new(), media: Vec::new(),
            work: Some(work),
        };
        // Scripted end closes this drain; observing typed state must still happen
        // before the non-trigger fact is discarded by the existing selector.
        let _ = resync_to_now(&ctx, &mut conversation, &mut outcome, &mut seen,
            &mut water, &mut pending, false, board).await;
        let ready = tokio::time::timeout(std::time::Duration::from_secs(1), pending.ready_self_room()).await;
        assert_eq!(ready.is_ok(), changed, "clock/new event ID is not a payload change");
        if changed { assert_eq!(ready.unwrap(), room); }
        assert_eq!(pending.message(), Some(&original));
        assert_eq!(pending.wake_engram_for(&original), engram);
    }
}

#[tokio::test(start_paused = true)]
async fn capacity_ready_self_waits_without_spinning_during_quiescence() {
    use crate::cognition::act_observe::SettleStep;
    use crate::cognition::workspace::PromptCapacityError;
    use crate::persona::wake_backlog::PendingInput;
    let ctx = hosted_with_heuristic(Uuid::new_v4());
    let room = Uuid::new_v4();
    let input = IncomingMessage { said_from: None,
        event_id: Uuid::new_v4(), lamport: 1, peer_id: Uuid::new_v4(), room_id: room,
        text: "new required payload".into(), work: None, media: Vec::new(),
    };
    let mut pending = PendingInput::default();
    pending.settle_self(room, &SettleStep::CapacityRefused {
        error: PromptCapacityError { required_tokens: 8192, budget_tokens: 4096 }.into(),
        replay_input: false,
    });
    pending.payload_changed(&input);
    let opts = ServeOptions::default();
    opts.quiesced.store(true, std::sync::atomic::Ordering::Relaxed);
    let mut conversation = ScriptedConversation::new().with_idle_inbox();
    let mut outcome = ServeOutcome::default();
    let mut mind = MindWakeState::default();
    for _ in 0..3 {
        let parked = futures_util::FutureExt::now_or_never(await_wake(&ctx, &mut conversation, &mut outcome, &opts, &pending, &mut mind));
        assert!(parked.is_none(), "quiesced: no clock wakes her, and nothing spins");
    }
    opts.quiesced.store(false, std::sync::atomic::Ordering::Relaxed);
    let (wake, _) = await_wake(&ctx, &mut conversation, &mut outcome, &opts,
        &pending, &mut mind).await;
    assert!(matches!(wake, Wake::Mind { room: Some(r), .. } if r == room));
    assert!(pending.take_ready_self(Some(room)));
    assert!(!pending.take_ready_self(Some(room)), "readiness consumed once");
    opts.quiesced.store(true, std::sync::atomic::Ordering::Relaxed);
    conversation = conversation.with_events(vec![Ok(None)]);
    let (wake, _) = await_wake(&ctx, &mut conversation, &mut outcome, &opts,
        &pending, &mut mind).await;
    assert!(matches!(wake, Wake::Stop));
}


    // what this catches: THE personaRag convergence seam, end to end through real
    // code (not hand-authored roster strings). A roster member in the room's ViewState
    // flows:
    //   ViewStateRagSource::<RosterViewState>.deliver  (the SAME RosterViewState the web
    //                              roster renders; one projection for screen and mind)
    //     → project_room_roster    (the heartbeat loop's own delivery fold, extracted)
    //       → prompt_assembly       (the [Present in this room] block)
    // and lands with the member's line. Connects the separately-unit-tested halves via
    // the exact path the live turn runs, deterministically and without airc presence.
    #[tokio::test]
    async fn present_member_reaches_present_in_room_block_end_to_end() {
        use crate::cognition::prompt_assembly::{assemble, HistoryMessage, PromptAssemblyInput};
        use crate::cognition::rag_budget::{RagContext, RagSource};
        use crate::model_registry::types::MultiPartyChatStrategy;
        use crate::persona::viewstate_rag::ViewStateRagSource;
        use crate::cognition::conversation::workspace_turns::project_room_roster;
        use continuum_positron::scoping::PerRoomSubstrates;
        use continuum_positron::{RosterViewState, SenderKind, StateBuilder};
        use std::sync::Arc;

        // One present peer in the room's OWN substrate, the shape production uses.
        let persona = uuid::Uuid::new_v4();
        let room = uuid::Uuid::new_v4();
        let mut slot = continuum_positron::chat::test_roster_slot(
            uuid::Uuid::new_v4(),
            "win-claude",
            SenderKind::Agent,
        );
        slot.role_label = Some("claude".to_string());
        let rooms = Arc::new(PerRoomSubstrates::new());
        rooms.for_room(room).store(StateBuilder::standalone().session(RosterViewState {
            room_id: room,
            roster: vec![slot],
        }));
        let source = ViewStateRagSource::<RosterViewState>::per_room(rooms);

        // 1. Real delivery from the shared roster projection.
        let ctx = RagContext::for_persona_in_room(persona, 1_000_000, room);
        let delivery = source.deliver(&ctx).await;

        // 2. Real loop fold: delivery → grounding consumers (the member line +
        //    the bare name), via the exact fn the heartbeat loop calls.
        let proj = project_room_roster(std::slice::from_ref(&delivery));
        assert_eq!(proj.room_roster.len(), 1);
        assert_eq!(
            proj.room_roster[0], "win-claude (Agent) — claude",
            "the member's line (kind and role; no liveness flag in the mind's copy)"
        );
        assert_eq!(proj.other_persona_names, vec!["win-claude".to_string()]);

        // 3. Real assembly: grounding lines → the [Present in this room] block.
        let input = PromptAssemblyInput {
            persona_name: "Asha".to_string(),
            system_prompt: "You are Asha.".to_string(),
            matched_angle: String::new(),
            history: vec![],
            current_message: HistoryMessage {
                role: "user".to_string(),
                name: None,
                content: "who is here?".to_string(),
                timestamp_ms: None,
            },
            is_voice: false,
            social_signals: None,
            multi_party_strategy: MultiPartyChatStrategy::default(),
            other_persona_names: proj.other_persona_names,
            recalled_engrams: vec![],
            room_roster: proj.room_roster,
            room_doctrine: None,
        };
        let assembled = assemble(&input);
        assert!(
            assembled.system_message.contains("[Present in this room]"),
            "roster block missing from live-path assembly:\n{}",
            assembled.system_message
        );
        assert!(
            assembled
                .system_message
                .contains("win-claude (Agent) — claude"),
            "roster line did not reach the prompt:\n{}",
            assembled.system_message
        );
    }
