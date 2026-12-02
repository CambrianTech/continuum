use super::*;
use continuum_context::source::Source;
use continuum_context::view::{Claim, GrantMismatch, View};
use std::sync::Arc;

use crate::cognition::engram::{AircMessageRef, EngramKind, TrustState};

fn heard(id: uuid::Uuid, line: uuid::Uuid, content: &str, at_ms: u64) -> Engram {
    Engram {
        context_id: None,
        id,
        kind: EngramKind::Episodic,
        content: content.to_owned(),
        origin: EngramOrigin::Airc(AircMessageRef {
            transport: "airc".to_owned(),
            room_id: uuid::Uuid::from_u128(0x6E).to_string(),
            message_id: line.to_string(),
            sender_id: "a-peer".to_owned(),
            sent_at_ms: at_ms,
            received_at_ms: at_ms,
            content_hash: "h".to_owned(),
            signature: "s".to_owned(),
            proof_refs: Vec::new(),
            schema_version: "v1".to_owned(),
            client_name: None,
        }),
        recall_keys: Vec::new(),
        admitted_at_ms: at_ms,
        trust_state_at_admission: TrustState::ApprovedPeer,
        admission_trace_id: None,
    }
}

fn recall(persona: uuid::Uuid, room: uuid::Uuid, memories: Vec<(Engram, u64)>, conversation: Vec<u128>) -> Collected<Recall> {
    let memories = memories.into_iter().map(|(engram, weight)| Recalled { engram, weight }).collect();
    Recall { persona, frame: Arc::new(RecalledFrame { room, for_line: None, memories }), conversation }.source()
}

fn whole(claims: &[Claim]) -> Vec<usize> {
    claims.iter().map(|claim| claim.full).collect()
}

// what this catches (Benchy on the M5, 2026-12-01, 12918724fb: 48 `[recall]` blocks, one memory at
// two points of one prompt): recall re-rendered each act, its ages ticking, so the same memory
// appended again. Recalled again hours later and re-ranked, a memory is the item she holds: her
// view appends nothing; only a memory she had not recalled appends, once.
#[test]
fn a_memory_recalled_again_hours_later_appends_nothing() -> Result<(), GrantMismatch> {
    let (persona, room) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let (a, b, c) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let at = 1_796_000_000_000;
    let first = recall(persona, room, vec![(heard(a, uuid::Uuid::new_v4(), "the lane is mine", at), 2), (heard(b, uuid::Uuid::new_v4(), "tests pass on main", at), 1)], vec![]);
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&first as &dyn Source<_>], whole)?;
    let later = recall(persona, room, vec![(heard(b, uuid::Uuid::new_v4(), "tests pass on main", at), 5), (heard(a, uuid::Uuid::new_v4(), "the lane is mine", at), 1)], vec![]);
    assert_eq!(view.advance(&[&later as &dyn Source<_>]).items, 0);
    let newer = recall(persona, room, vec![(heard(c, uuid::Uuid::new_v4(), "review is waiting", at), 1)], vec![]);
    assert_eq!(view.advance(&[&newer as &dyn Source<_>]).items, 1);
    assert_eq!(view.render().filter(|m: &&ContextMessage| m.text.contains("the lane is mine")).count(), 1);
    Ok(())
}

// what this catches: recall re-serving the conversation to itself (the burst dedup's text
// containment, deleted). A memory formed from a line her conversation shows is that line: the
// conversation keeps it, recall leaves it, by the line's event id, never its text.
#[test]
fn a_memory_of_a_line_her_conversation_shows_is_left_to_the_conversation() {
    let (persona, room, line) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let shown = heard(uuid::Uuid::new_v4(), line, "ship it after review", 1);
    let past = heard(uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), "the gateway is on 58057", 1);
    let source = recall(persona, room, vec![(shown, 2), (past, 1)], vec![line.as_u128()]);
    let items = source.items();
    assert_eq!(items.len(), 1);
    assert!(items[0].full().text.contains("58057"));
}

// what this catches: the join reading only this act's burst, so a line her view still shows from
// earlier in the epoch came back as a recalled memory beside it. The lines her view renders are
// held, whether or not this act's burst carries them.
#[test]
fn a_line_her_view_still_shows_from_an_earlier_act_is_held() -> Result<(), GrantMismatch> {
    use super::super::conversation::{Conversation, Turn};
    use super::super::Role;
    let persona = uuid::Uuid::new_v4();
    let (earlier, never) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let conversation = Conversation {
        persona,
        turns: vec![Turn { key: earlier.to_string(), role: Role::User, line: "Aris: the lane is mine".to_owned(), pointer: None }],
        arrived: None,
    };
    let (view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&conversation as &dyn Source<_>], whole)?;
    let memories = vec![
        Recalled { engram: heard(uuid::Uuid::new_v4(), earlier, "the lane is mine", 1), weight: 2 },
        Recalled { engram: heard(uuid::Uuid::new_v4(), never, "tests pass on main", 1), weight: 1 },
    ];
    assert_eq!(lines_held(&memories, std::iter::empty(), Some(&view)), vec![earlier.as_u128()]);
    Ok(())
}

// what this catches: every memory a root with no cause, so the causal tree had no edge from what
// she perceived to what it made her recall. A memory recalled for a line follows from that line's
// element, the one her conversation and her act's tail hold it under.
#[test]
fn a_memory_follows_from_the_line_it_was_recalled_for() {
    let (persona, room, line) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let memories = vec![Recalled { engram: heard(uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), "tests pass on main", 1), weight: 1 }];
    let source = Recall { persona, frame: Arc::new(RecalledFrame { room, for_line: Some(line), memories }), conversation: vec![] }.source();
    let expected = continuum_context::cause::Cause::Of(element(persona, Producer::Turn, line.to_string().as_bytes()));
    assert_eq!(source.items()[0].cause(), expected);
}
