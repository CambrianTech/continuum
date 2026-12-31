#![cfg(test)]

use super::*;
use crate::cognition::conversation::salience::{Expectation, ExpectedVerdict, ObservedVerdict, SalienceReason};

const ME: Uuid = Uuid::from_u128(0x1);
const PEER: Uuid = Uuid::from_u128(0x2);
const PERSON: Uuid = Uuid::from_u128(0x3);
const A: Uuid = Uuid::from_u128(0xa);
const B: Uuid = Uuid::from_u128(0xb);

fn event(room: Uuid, from: Uuid, target: airc_core::MentionTarget, lamport: u64, text: &str) -> airc_core::TranscriptEvent {
    airc_core::TranscriptEvent {
        event_id: airc_core::EventId::new(),
        room_id: airc_core::RoomId::from_uuid(room),
        peer_id: PeerId::from_uuid(from),
        client_id: airc_core::ClientId::new(),
        kind: airc_core::TranscriptKind::Message,
        occurred_at_ms: 1_000 + lamport,
        lamport,
        target,
        headers: Default::default(),
        body: Some(airc_core::Body::text(text)),
        attachment: None,
        receipt: None,
        metadata: serde_json::Value::Null,
    }
}

fn line(event: &airc_core::TranscriptEvent) -> SpeechLine {
    SpeechLine::from_event(event, PeerId::from_uuid(ME))
}

fn region() -> PerceptionRegion {
    region_with_saved(None)
}

// what this catches (Joel, 2026-12-09: "If she wants to stay up reading she can"): the substrate choosing when she
// rests. Waiting is hers: after she says she expects something by a time, her own time does not call her until it
// falls due; with no expectation set, a quiet world calls her every time her turn ends.
#[test]
fn she_waits_only_when_she_said_she_waits() {
    let mut r = region();
    r.join(A, "general");
    assert_eq!(r.wake_for(1), Some(Wake::Own));
    r.turned();
    r.set_continuation(Some(Continuation {
        activity: A,
        note: "submitted; I'll wait for the review".into(),
        expectation: Some(Expectation { text: "review passes".into(), by_ms: Some(1_000), verdict: None }),
        written_at_ms: 1,
    }));
    r.turn_ended(TurnEnd::Went);
    assert_eq!(r.wake_for(500), None, "she said she waits: her own time does not call her");
    assert!(matches!(r.wake_for(1_001), Some(Wake::Continuation { .. })), "what she waited for fell due");
    r.turned();
    r.set_continuation(Some(Continuation { activity: A, note: "reading the design docs".into(), expectation: None, written_at_ms: 2 }));
    r.turn_ended(TurnEnd::Went);
    assert_eq!(r.wake_for(1_002), Some(Wake::Own), "no wait said: she keeps going");
}

// what this catches: a mind put to sleep (Joel 2026-12-01: "She's not sleeping dude ever"), and a mind served
// the same input with nothing new (Joel 2026-12-01: "We wake them when we have something. They can ignore it";
// Aiko, 16 turns in 16 minutes, every one a yield). Her first turn in a life is served; after a turn ends she
// is served again the moment anything reaches her, a quiet line included, never under her own turn and never
// on her own words; anything louder goes first.
#[test]
fn her_own_time_is_hers_whenever_no_turn_runs_and_louder_calls_go_first() {
    let mut r = region();
    r.join(A, "general");
    assert_eq!(r.wake_for(1), Some(Wake::Own), "no turn yet in this life");
    r.turned();
    assert_eq!(r.wake_for(2), None, "never under her own turn");
    r.turn_ended(TurnEnd::Went);
    assert_eq!(r.wake_for(3), Some(Wake::Own), "a quiet world is still her own time: never a coma");
    r.turned();
    r.turn_ended(TurnEnd::Went);
    r.observe_speech(A, line(&event(A, PERSON, airc_core::MentionTarget::All, 1, "how is it going?")), 4);
    assert!(matches!(r.wake_for(5), Some(Wake::Perceive { activity: A, .. })), "a human calls before her own time");
}

// what this catches: a mind passing in a loop because her own time called her back the moment she passed (Aris
// on the M5, 2026-12-09 14:54-15:00Z, a pass every 5-48 s). Her pass is her rest: she sleeps until something new
// reaches her; a quiet line wakes her, and a turn that ends any other way is her own time again.
#[test]
fn her_pass_is_her_rest_until_something_new_reaches_her() {
    let mut r = region();
    r.join(A, "general");
    assert_eq!(r.wake_for(1), Some(Wake::Own));
    r.turned();
    r.turn_ended(TurnEnd::Slept);
    assert_eq!(r.wake_for(2), None, "she slept: her own time does not call her");
    r.observe_speech(A, line(&event(A, PERSON, airc_core::MentionTarget::All, 1, "anyone around?")), 3);
    assert!(matches!(r.wake_for(4), Some(Wake::Perceive { activity: A, .. })), "something new wakes her");
    r.turned();
    r.perceived(A, &ActivityCursor { chat_lamport: 1, chat_event_id: None, views: Default::default() });
    r.turn_ended(TurnEnd::Went);
    assert_eq!(r.wake_for(5), Some(Wake::Own), "she went on: her own time is hers again");
}

// what this catches: a private continuation sealed before a restart that does not
// continue after it (sink 10's point: it survives, but only through her mind store).
// Restored at boot, her first wake is Resume, exactly as for an open one.
#[test]
fn a_restored_private_continuation_resumes_her_first_wake() {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
    assert_ne!(r.wake_for(1), Some(Wake::Resume), "nothing saved, nothing to resume");
    let mind = crate::cognition::mind_room::mind_room_id(ME);
    r.restore_private_continuation(
        Continuation { activity: mind, note: "a private plan".into(), expectation: None, written_at_ms: 1 },
    );
    assert_eq!(r.continuation().map(|c| c.activity), Some(mind));
    assert_eq!(r.wake_for(3), Some(Wake::Resume), "her private thread continues after a restart");
}

// what this catches: a private continuation (her note, in her mind room) written to
// mind-state.json in plaintext (sink 10 of PRIVACY-OF-THOUGHT.md). She holds it in
// memory; the file holds neither it nor its note, and an open continuation still saves.
#[test]
fn a_private_continuation_is_never_written_to_her_mind_state() {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
    let mind = crate::cognition::mind_room::mind_room_id(ME);
    r.set_continuation(
        Some(Continuation { activity: mind, note: "a private plan".into(), expectation: None, written_at_ms: 1 }),
    );
    r.save(dir.path(), 2).expect("test: the region saves");
    assert_eq!(r.continuation().map(|c| c.activity), Some(mind), "she still holds it");
    // raw bytes: a sealed file is not text, and skipping what is not text would check nothing
    let on_disk: Vec<Vec<u8>> = std::fs::read_dir(dir.path())
        .expect("test: the dir lists")
        .map(|entry| std::fs::read(entry.expect("test: an entry").path()).expect("test: a saved file reads"))
        .collect();
    assert!(!on_disk.is_empty(), "something was saved");
    let plan = b"a private plan";
    assert!(!on_disk.iter().any(|file| file.windows(plan.len()).any(|bytes| bytes == plan)), "no plaintext note on disk");
    assert!(MindState::load(dir.path()).continuation.is_none(), "no continuation on disk");
    r.set_continuation(
        Some(Continuation { activity: A, note: "an open plan".into(), expectation: None, written_at_ms: 3 }),
    );
    r.save(dir.path(), 4).expect("test: the region saves");
    assert_eq!(MindState::load(dir.path()).continuation.map(|c| c.note), Some("an open plan".to_string()));
}

/// Boot from a peer dir that holds `saved` (a prior sitting's continuation), so
/// Resume means what it means in production: a continuation read from disk.
fn region_with_saved(saved: Option<Continuation>) -> PerceptionRegion {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    if let Some(c) = saved {
        let mut m = MindState::default();
        m.continuation = Some(c);
        m.save(dir.path(), 0).expect("test: the region saves");
    }
    let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
    r.note_human(PERSON);
    r.join(A, "career-wrangler");
    r.join(B, "workshop");
    std::mem::forget(dir);
    r
}

// what this catches: the consumer's double-turn guard and the view's drain. A human's
// line leaves B pending (loud, unread), which a Perceive recheck reads as "start a turn
// in B"; once her turn took B in (`perceived`), B is no longer pending, so the same
// line cannot start a second turn, and its view is emptied.
#[test]
fn membership_and_surface_readiness_commute_without_rejoining_on_a_late_frame() {
    let mut r = region();
    r.leave(A);
    r.camera_pending(A, true, 10);
    assert!(!r.is_in(A));
    let id = Uuid::from_u128(1234);
    r.join_observed(A, "studio".into(), Some(id), 11);
    assert!(r.is_pending(A));
    assert_eq!(r.pending_speech(A), 0);
    r.leave(A);
    r.camera_pending(A, true, 12);
    r.join_observed(A, "studio".into(), None, 13);
    assert!(!r.is_pending(A), "a revoked observation cannot wake a new membership");
    r.camera_pending(A, true, 14);
    assert!(r.is_pending(A));
}

#[test]
fn a_chosen_camera_can_call_in_silence_and_a_chat_cursor_cannot_consume_it() {
    let mut r = region();
    r.join(A, "studio");
    r.set_dial(AttentionDial::deep());
    r.camera_pending(A, true, 30);
    assert!(r.is_pending(A));
    assert_eq!(r.pending_speech(A), 0);
    assert!(!matches!(r.wake_for(31), Some(Wake::Perceive { .. })));
    r.perceived(A, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
    r.set_dial(AttentionDial::default());
    assert!(matches!(r.wake_for(32), Some(Wake::Perceive { activity: A, salience })
        if salience.reasons == [salience::SalienceReason::CameraChanged]));
    r.camera_pending(A, false, 33);
    assert!(!r.is_pending(A));
    r.camera_pending(A, true, 34);
    r.observe_speech(A, line(&event(A, PERSON, airc_core::MentionTarget::All, 4, "ready?")), 35);
    r.camera_pending(A, false, 36);
    assert!(r.is_pending(A), "retiring a view cannot consume speech");
    r.leave(A);
    r.camera_pending(A, true, 37);
    assert!(!r.is_in(A), "a late notification cannot rejoin a room");
}

#[test]
fn a_room_she_took_in_is_no_longer_pending() {
    let mut r = region_with_saved(None);
    let _ = r.wake_for(0);
    r.observe_speech(B, line(&event(B, PERSON, airc_core::MentionTarget::All, 3, "how is it going?")), 12);
    assert!(r.is_pending(B), "a human's unread line in B is pending");
    assert!(!r.is_pending(A), "nothing arrived in A");
    r.perceived(B, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
    assert!(!r.is_pending(B), "taken in: no second turn from the same line");
}

// what this catches: THE integrated-self acceptance (EVENT-MIND §4). While she
// is deep in A, a peer's line in B is Notable and does not wake her, but a
// human speaking in B is Addressed... and under Deep still does not pass; a
// mention passes nothing but Urgent; and the strip knows both activities the
// whole time. Under Normal, the human in B wakes her for B while A keeps its
// line. A per-room turn cannot pass this test.
#[test]
fn she_knows_both_activities_and_wakes_only_past_her_dial() {
    let mut r = region_with_saved(Some(Continuation { activity: A, note: "next: run the suite".into(), expectation: None, written_at_ms: 0 }));
    r.set_dial(AttentionDial::deep());
    assert_eq!(r.wake_for(1), Some(Wake::Resume), "first wake after boot continues her saved state");
    r.turned();
    assert_eq!(r.wake_for(2), None, "Resume fires once");

    r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 1, "working")), 10);
    let wake = r.observe_speech(B, line(&event(B, PEER, airc_core::MentionTarget::All, 2, "hi all")), 11);
    assert_eq!(wake, None, "a peer's line in B under Deep does not wake her");
    let snap = r.snapshot(0);
    assert_eq!(snap.load.live_activities, 2);
    assert_eq!(snap.load.unread_total, 2, "awareness is total even when the door is shut");
    assert!(snap.render_lines()[0].contains("next: run the suite"));

    let wake = r.observe_speech(B, line(&event(B, PERSON, airc_core::MentionTarget::All, 3, "how is it going?")), 12);
    assert_eq!(wake, None, "Addressed does not pass Deep either");
    assert_eq!(r.wake_for(13), None);

    r.set_dial(AttentionDial::default());
    match r.wake_for(15) {
        Some(Wake::Perceive { activity, salience }) => {
            assert_eq!(activity, B);
            assert!(salience.reasons.iter().any(|x| matches!(x, SalienceReason::HumanSpoke { who } if *who == PERSON)));
        }
        other => panic!("Normal admits a human in B: {other:?}"),
    }
    // She looks at B; her cursor there moves; A is still unread and still hers.
    r.perceived(B, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
    assert_eq!(r.cursor(B).expect("test: B is joined").chat_lamport, 3);
    assert!(r.cursor(A).is_none(), "a turn that did not look at A leaves A unread");
    assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).expect("test: A has a line").unread, 1);
}

// what this catches: the three-job signal reaching the wake. A failed verdict on
// her held card while her continuation expects a pass is Urgent and passes even
// a Deep dial, with the typed Surprise on the wake; her own deadline passing
// with nothing new wakes her as Continuation.
#[test]
fn surprise_passes_a_deep_dial_and_her_own_deadline_wakes_her() {
    let mut r = region();
    let card = Uuid::from_u128(0x9);
    r.note_human(PERSON);
    r.seed_her_cards(vec![card]);
    r.set_dial(AttentionDial::deep());
    r.set_continuation(
        Some(Continuation {
            activity: A,
            note: "submitted; expect a pass".into(),
            expectation: Some(Expectation { text: "review passes".into(), by_ms: Some(1_000), verdict: Some(ExpectedVerdict::Passed) }),
            written_at_ms: 0,
        }),
    );
    r.turned();
    assert_eq!(r.wake_for(2), None, "a fresh boot has nothing to resume; nothing yet, not due");
    assert!(matches!(r.wake_for(1_001), Some(Wake::Continuation { .. })), "her deadline passed with nothing new");

    let wake = r.observe_board(A, vec![BoardChange::Reviewed { card_id: card, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 1_002);
    match wake {
        Some(Wake::Perceive { activity, salience }) => {
            assert_eq!(activity, A);
            assert_eq!(salience.level, SalienceLevel::Urgent);
            assert!(salience.reasons.iter().any(|x| matches!(x, SalienceReason::Surprise { .. })));
        }
        other => panic!("a contradicted expectation is Urgent and passes Deep: {other:?}"),
    }
}

// what this catches: the drain contract the loop builds on. take_board hands the
// typed changes over once and clears them; pending_speech counts lines but the
// region never holds their text (the turn pages it from the one truth).
#[test]
fn the_loop_drains_board_changes_once_and_counts_speech() {
    let mut r = region();
    r.note_human(PERSON);
    r.seed_her_cards(vec![Uuid::from_u128(0x9)]);
    r.observe_board(A, vec![BoardChange::Moved { card_id: Uuid::from_u128(0x9), by: PEER }], 1);
    r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 1, "hi")), 2);
    assert_eq!(r.pending_speech(A), 1);
    let taken = r.take_board(A);
    assert_eq!(taken.len(), 1);
    assert!(r.take_board(A).is_empty(), "handed over once");
    assert_eq!(r.pending_speech(A), 1, "speech is counted, not drained by take_board");
    r.perceived(A, &ActivityCursor { chat_lamport: 1, chat_event_id: None, views: Default::default() });
    assert_eq!(r.pending_speech(A), 0);
}

// what this catches: untimed events (occurred_at_ms 0) never read as "now".
// 110 of 126 lines in a live prompt were untimed on 2026-10-04; if they set
// recency, every replayed room would look like it just spoke.
#[test]
fn an_untimed_event_does_not_set_recency() {
    let mut r = region();
    let mut e = event(A, PEER, airc_core::MentionTarget::All, 1, "old");
    e.occurred_at_ms = 0;
    r.observe_speech(A, line(&e), 50);
    assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).expect("test: A has a line").last_activity_ms, None);
    r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 2, "new")), 60);
    assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).expect("test: A has a line").last_activity_ms, Some(1_002));
}

// what this catches: the 2026-10-04 leak (a view growing with every line in a room nobody drained),
// answered by holding what is read, never a cap: spoken lines are counted, not copied (their words
// are paged from the room digest), and a board change supersedes only the same kind on the same card,
// so a flood of moves keeps one while a review beside them stays. Perceiving clears both.
#[test]
fn an_unperceived_view_holds_a_count_of_lines_and_the_newest_change_of_each_kind_per_card() {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
    r.join(A, "a");
    for i in 0..1_000 {
        r.observe_speech(A, SpeechLine { sender: Uuid::new_v4(), addressed_to_me: false, occurred_at_ms: 1_000 + i }, 2_000 + i);
    }
    let card = Uuid::from_u128(0xCA7D);
    let review = BoardChange::Reviewed { card_id: card, outcome: ObservedVerdict::Passed, reviewer: PEER, review: Uuid::from_u128(1) };
    r.observe_board(A, vec![review.clone()], 3_000);
    for _ in 0..50 {
        r.observe_board(A, vec![BoardChange::Moved { card_id: card, by: PEER }], 3_001);
    }
    let view = r.views.get(&A).expect("test: A has a view");
    assert_eq!(view.speech, 1_000, "every line counted, none held");
    assert_eq!(view.board, vec![review, BoardChange::Moved { card_id: card, by: PEER }], "one move, and the review beside it");
    r.perceived(A, &ActivityCursor { chat_lamport: 1_000, chat_event_id: None, views: Default::default() });
    let view = r.views.get(&A).expect("test: A has a view");
    assert!(view.speech == 0 && view.board.is_empty(), "perceiving the activity clears the count and the changes");
}


// what this catches (GENE-REUSE-FORK-MINT.md §3, step 1; Kimi §12: "no score attached
// to any of my surprises"): her stated expectation against the room's verdict on a
// card she holds moves a NUMBER she can read, contradicted and confirmed both; a
// verdict on a card she does not hold, or with no expectation stated, moves nothing;
// perceiving the activity never clears it; the strip renders it with its counts.
#[test]
fn her_surprise_is_a_number_with_its_counts_and_only_her_expectations_move_it() {
    let dir = tempfile::tempdir().expect("test: a temp dir");
    let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
    r.join(A, "career-wrangler");
    let mine = Uuid::from_u128(0x9);
    let theirs = Uuid::from_u128(0x10);
    r.note_human(PERSON);
    r.seed_her_cards(vec![mine]);
    // No expectation stated: a verdict is news, not a surprise count.
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 5);
    assert_eq!(r.views[&A].surprise.s(), None);
    r.set_continuation(
        Some(Continuation {
            activity: A,
            note: "submitted; expect a pass".into(),
            expectation: Some(Expectation { text: "review passes".into(), by_ms: None, verdict: Some(ExpectedVerdict::Passed) }),
            written_at_ms: 0,
        }),
    );
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 10);
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: theirs, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 11);
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Passed, reviewer: PEER, review: Uuid::new_v4() }], 12);
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Unknown, reviewer: PEER, review: Uuid::new_v4() }], 13);
    let t = r.views[&A].surprise;
    assert_eq!((t.contradicted, t.confirmed), (1, 1), "one contradicted, one confirmed; theirs and Unknown count nothing");
    assert_eq!(t.s(), Some(0.5));
    let strip = r.snapshot(0).render_lines().join("\n");
    assert!(strip.contains("surprise 0.50 (1 of 2 expectations contradicted)"), "{strip}");
    r.perceived(A, &ActivityCursor { chat_lamport: 99, chat_event_id: None, views: Default::default() });
    assert_eq!(r.views[&A].surprise.s(), Some(0.5), "perceiving clears news, never her record");
    // what this catches (2026-10-06, Joel's no-replay rule): the same review delivered
    // again (a replayed gap, a re-sent event) does not move her number, which gates
    // whether she trains; a NEW review of the same card does.
    let review = Uuid::from_u128(0xabc);
    let again = || vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review }];
    r.observe_board(A, again(), 30);
    let once = r.views[&A].surprise;
    r.observe_board(A, again(), 31);
    assert_eq!(r.views[&A].surprise, once, "a duplicate delivery is counted once");
    r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::from_u128(0xabd) }], 32);
    assert_eq!(r.views[&A].surprise.contradicted, once.contradicted + 1, "a new review counts");
}

#[test]
fn an_older_address_can_win_the_wake_without_hiding_another_rooms_view() {
    let mut r = region();
    r.observe_speech(A, line(&event(A, PERSON, airc_core::MentionTarget::All, 1, "ready?")), 1_001);
    r.camera_pending(B, true, 1_002);
    assert!(matches!(r.wake_for(1_003), Some(Wake::Perceive { activity: A, .. })));
    assert_eq!(r.waiting_view(), Some(B));
    r.camera_pending(B, false, 1_004);
    assert_eq!(r.waiting_view(), None);
    assert!(matches!(r.wake_for(1_005), Some(Wake::Perceive { activity: A, .. })));
}

#[test]
fn reading_chat_between_actions_does_not_rotate_an_unseen_camera() {
    let mut r = region();
    r.join(A, "studio");
    r.join(B, "workshop");
    r.camera_pending(A, true, 1);
    r.camera_pending(B, true, 2);
    r.turned();
    // A line is read during work elsewhere. No visual walk has consumed either picture.
    for n in 1..=4 {
        r.perceived(A, &ActivityCursor { chat_lamport: n, chat_event_id: None, views: Default::default() });
        r.camera_pending(A, true, 2 + n);
    }
    r.turn_ended(TurnEnd::Went);
    assert!(matches!(r.wake_for(7), Some(Wake::Perceive { activity: A, .. })));
    r.turned();
    r.camera_settled(A, true, 8);
    r.turn_ended(TurnEnd::Went);
    assert_eq!(r.wake_for(9), Some(Wake::Own));
    r.turned();
    r.turn_ended(TurnEnd::Went);
    assert!(matches!(r.wake_for(10), Some(Wake::Perceive { activity: B, .. })));
}

#[test]
fn changing_cameras_share_attention_with_each_other_and_her_own_time() {
    let mut r = region();
    r.join(A, "one");
    r.join(B, "two");
    r.camera_pending(A, true, 1);
    r.camera_pending(B, true, 2);
    for n in 0..6 {
        let next = if n % 2 == 0 { A } else { B };
        let now = 3 + n * 4;
        for _ in 0..2 {
            assert!(matches!(r.wake_for(now), Some(Wake::Perceive { activity, .. }) if activity == next));
        }
        r.turned();
        // The just-served channel already has a newer frame.
        r.camera_settled(next, true, now + 1);
        r.turn_ended(TurnEnd::Went);
        assert_eq!(r.wake_for(now + 2), Some(Wake::Own));
        r.turned();
        r.turn_ended(TurnEnd::Went);
    }
}

#[test]
fn a_waiting_plan_yields_to_a_picture_until_the_plan_is_due() {
    let mut r = region();
    r.join(A, "studio");
    r.set_continuation(Some(Continuation {
        activity: A,
        note: "check result".into(),
        expectation: Some(Expectation { text: "delivery".into(), by_ms: Some(100), verdict: None }),
        written_at_ms: 1,
    }));
    r.camera_pending(A, true, 5);
    r.turned();
    r.camera_settled(A, true, 10);
    r.turn_ended(TurnEnd::Went);
    assert!(matches!(r.wake_for(11), Some(Wake::Perceive { activity: A, .. })));
    assert!(matches!(r.wake_for(101), Some(Wake::Continuation { .. })));
    assert!(r.is_pending(A));
}
