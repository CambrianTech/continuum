#![cfg(test)]

use std::sync::Arc;

use super::entity::{ToolHeadRecord, ToolHeadStore};
use super::*;
use tool_working_set::vocab::ToolSchema;

fn vocab() -> Vocabulary {
    let schema = |name: &str, tokens| ToolSchema { name: name.into(), description: format!("{name} does one thing"), tokens };
    Vocabulary::new(vec![
        schema("commands/help", 100),
        schema("code/read", 100),
        schema("code/edit", 300),
        schema("web/fetch", 200),
    ])
    .expect("small vocabulary")
}

fn cost() -> CostModel {
    // one extra act costs 2,000 prompt-token equivalents: decode 200 tokens at a 10x rate ratio
    CostModel { prefill_tokens_per_s: 100.0, decode_tokens_per_s: 10.0, act_decode_tokens: 200.0, act_overhead_ms: 0.0, samples: 1 }
}

fn verbs(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

fn at(minutes: u64) -> EpochMs {
    EpochMs::from_millis(1_800_000_000_000 + minutes * 60_000)
}

fn names(head: &HeadSet, vocab: &Vocabulary) -> Vec<String> {
    head.tools().iter().map(|tool| vocab.name(*tool).to_owned()).collect()
}

// what this catches: the head moving mid-epoch (a re-prefill of everything after the system
// prompt), or a turnover adopting something other than the head the budget reserved for.
#[test]
fn the_head_changes_only_at_a_turnover_and_to_the_head_that_was_reserved() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let room = Some(Uuid::from_u128(7));
    for minute in 0..6 {
        head.note(at(minute), room, &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    }
    let here = room.map(ActivityId);
    let next = head.next(at(6), here, 10_000, &cost()).expect("a call to learn from");
    assert!(names(&next, &vocab()).contains(&FINDER.to_owned()), "the finder is always held");
    assert_eq!(head.hold_at(at(9), here).head, None, "nothing is adopted before a turnover");
    head.note(at(7), room, &verbs(&["code/read"]), &[], "code/read(file_path=b.rs)");
    assert_eq!(head.hold_at(at(9), here).head, None, "an act inside the epoch never moves the head");
    head.turn_over(at(8), here, Some(&names(&next, &vocab())[..]));
    assert_eq!(head.hold_at(at(9), here).head, Some(names(&next, &vocab())));
}

// what this catches: a verb found with commands/help not becoming callable for the rest of the
// epoch, a held verb counted as loaded, or the tail surviving into the next epoch's head.
#[test]
fn a_found_verb_is_loaded_until_the_epoch_ends() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let vocab = vocab();
    let held = HeadSet::of(&vocab, vec![vocab.id("commands/help").expect("listed"), vocab.id("code/read").expect("listed")]);
    head.turn_over(at(0), None, Some(&names(&held, &vocab)[..]));
    head.note(at(1), None, &verbs(&["commands/help"]), &verbs(&["web/fetch", "code/read"]), "commands/help(name=web/fetch)");
    assert_eq!(head.hold_at(at(9), None).tail, verbs(&["web/fetch"]));
    head.turn_over(at(2), None, Some(&names(&held, &vocab)[..]));
    assert!(head.hold_at(at(9), None).tail.is_empty());
}

// what this catches: the miss/waste receipt counting a verb she called twice as two finds, or
// charging waste for a held verb she did use.
#[test]
fn an_ended_epoch_reports_its_misses_and_waste_against_the_head_it_held() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let vocab = vocab();
    let held = HeadSet::of(&vocab, vec![vocab.id("commands/help").expect("listed"), vocab.id("code/edit").expect("listed")]);
    head.turn_over(at(0), None, Some(&names(&held, &vocab)[..]));
    for minute in 1..4 {
        head.note(at(minute), None, &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    }
    let cost = head.turn_over(at(5), None, Some(&names(&held, &vocab)[..])).expect("an epoch with calls ended");
    assert_eq!((cost.calls, cost.misses, cost.waste_tokens, cost.head_tokens, cost.learned), (3, 1, 400, 400, true));
}

// what this catches: her learned head not surviving a restart, or a second save inserting a
// second row for the same mind.
#[tokio::test]
async fn her_head_survives_a_restart_through_her_store() {
    let (adapter, _dir) = crate::orm::store::fresh_adapter().await;
    let store = Arc::new(crate::orm::OrmStore::<ToolHeadRecord>::new(adapter).await.expect("schema"));
    let persona = Uuid::from_u128(42);
    let kept = ToolHeadStore::new(Arc::clone(&store), persona);
    assert_eq!(kept.load().await.expect("read"), None);
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    head.note(at(1), None, &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    kept.keep(head.snapshot()).await.expect("first save");
    head.note(at(2), None, &verbs(&["code/edit"]), &[], "code/edit(file_path=a.rs)");
    kept.keep(head.snapshot()).await.expect("second save updates");
    assert_eq!(store.find_all().await.expect("rows").len(), 1);
    let restored = ToolHead::default();
    restored.restore(kept.load().await.expect("read").expect("kept"));
    assert_eq!(restored.snapshot(), head.snapshot());
}

/// Two activities of one mind, and the two heads the tests hold: the finder with `code/read`, the finder with `code/edit`.
fn two_activities() -> (Option<ActivityId>, Option<ActivityId>, Vec<String>, Vec<String>) {
    let vocab = vocab();
    let head = |verb: &str| HeadSet::of(&vocab, vec![vocab.id(FINDER).expect("listed"), vocab.id(verb).expect("listed")]);
    (Some(ActivityId(Uuid::from_u128(1))), Some(ActivityId(Uuid::from_u128(2))), names(&head("code/read"), &vocab), names(&head("code/edit"), &vocab))
}

// what this catches: one activity's turnover clearing the verbs another loaded or the required fields another's
// calls lacked (Kimi on the 5090, 2026-12-31: two tail verbs gone from a view that had not turned), and her return
// to the first activity finding anything but what she left there.
#[test]
fn a_turnover_changes_only_its_own_activitys_hold() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, reads, edits) = two_activities();
    head.turn_over(at(0), a, Some(&reads[..]));
    head.turn_over(at(0), b, Some(&edits[..]));
    head.note(at(1), b.map(|b| b.0), &verbs(&["commands/help"]), &verbs(&["web/fetch"]), "commands/help(name=web/fetch)");
    let lacked = Unmet { verb: "code/edit".into(), field: "added_by_this_build".into() };
    head.refused_for(at(1), b, &lacked);
    head.load(at(1), a, &verbs(&["code/edit"]));
    // A turns over twice while she is away from B
    head.turn_over(at(2), a, Some(&reads[..]));
    head.turn_over(at(3), a, Some(&reads[..]));
    assert_eq!(head.hold_at(at(9), b).tail, verbs(&["web/fetch"]), "what B loaded rides B's tail until B turns");
    assert!(head.hold_at(at(9), b).any_unmet(|unmet| *unmet == lacked), "the field B's call lacked is still B's to judge");
    assert_eq!(head.hold_at(at(9), b).head.as_deref(), Some(&edits[..]), "B holds the head B adopted");
    assert!(head.hold_at(at(9), a).tail.is_empty() && !head.hold_at(at(9), a).any_unmet(|_| true), "A's own turnover cleared A's tail, and B's refusal was never A's");
    // B turns: its tail and its refusal end with its epoch, and A is as she left it
    head.load(at(3), a, &verbs(&["web/fetch"]));
    head.turn_over(at(4), b, Some(&edits[..]));
    assert!(head.hold_at(at(9), b).tail.is_empty() && !head.hold_at(at(9), b).any_unmet(|_| true));
    assert_eq!((head.hold_at(at(9), a).head.as_deref(), head.hold_at(at(9), a).tail), (Some(&reads[..]), verbs(&["web/fetch"])), "her return to A finds A's hold");
}

// what this catches: a turnover adopting the head another activity's later act reserved (one slot, overwritten by
// every act), so a view turns over onto the head ranked for a different room.
#[test]
fn a_turnover_adopts_the_head_its_own_activitys_act_reserved() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, ..) = two_activities();
    for minute in 0..6 {
        head.note(at(minute), a.map(|a| a.0), &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    }
    // A's grant holds the finder alone (100 tokens)
    let for_a = head.next(at(6), a, 100, &cost()).expect("a call to learn from");
    // B acts after A reserved, with a grant that holds more
    let for_b = head.next(at(7), b, 10_000, &cost()).expect("a call to learn from");
    assert_ne!(names(&for_a, &vocab()), names(&for_b, &vocab()), "fixture: the two reservations differ");
    head.turn_over_reserved(at(8), a);
    assert_eq!(head.hold_at(at(9), a).head, Some(names(&for_a, &vocab())), "A adopts what A's act reserved");
    assert_eq!(head.hold_at(at(9), b).head, None, "B adopts nothing until B's own view turns over");
    head.turn_over_reserved(at(9), b);
    assert_eq!(head.hold_at(at(9), b).head, Some(names(&for_b, &vocab())), "B's reservation waited for B");
}

// what this catches: learning split by activity (what she learns in one room not ranking a verb in another), an
// epoch learning from calls made after it began in another activity, or an activity's ended epoch charged against
// another activity's head.
#[test]
fn learning_is_hers_and_each_epoch_is_charged_to_the_head_its_activity_held() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, reads, edits) = two_activities();
    head.turn_over(at(0), a, Some(&reads[..]));
    head.turn_over(at(0), b, Some(&edits[..]));
    for minute in 1..4 {
        head.note(at(minute), a.map(|a| a.0), &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
        head.note(at(minute), b.map(|b| b.0), &verbs(&["web/fetch"]), &[], "web/fetch(url=x)");
    }
    let untaught = head.snapshot().model;
    let in_a = head.turn_over(at(5), a, Some(&reads[..])).expect("A's epoch had calls");
    assert_eq!((in_a.calls, in_a.misses, in_a.waste_tokens), (3, 0, 100), "A's three reads against A's head: only the finder unused");
    let after_a = head.snapshot().model;
    assert_ne!(after_a, untaught, "her one model learned from A's epoch");
    let in_b = head.turn_over(at(6), b, Some(&edits[..])).expect("B's epoch had calls");
    assert_eq!((in_b.calls, in_b.misses, in_b.waste_tokens), (3, 1, 400), "B's fetches missed B's head, which held the finder and an unused edit");
    assert_ne!(head.snapshot().model, after_a, "and from B's, the same model");
    let uses = head.snapshot().uses;
    assert_eq!(uses.iter().filter(|record| record.room == a.map(|a| a.0)).map(|record| record.epoch).max(), uses.iter().filter(|record| record.room == a.map(|a| a.0)).map(|record| record.epoch).min(), "A's calls fell in A's one epoch, whatever B did meanwhile");
}

// what this catches: her calls regrouped by epoch (A1 B1 A2 read as A1 A2 B1), so her call-to-call chain learns a
// step she never made and her latest act is not her last; or an epoch counting another activity's calls as its
// own. Equal clock stamps keep the order she made them in.
#[test]
fn her_calls_stay_in_the_order_she_made_them_and_each_epoch_lists_its_own() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, ..) = two_activities();
    head.note(at(1), a.map(|a| a.0), &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    head.note(at(1), b.map(|b| b.0), &verbs(&["web/fetch"]), &[], "web/fetch(url=x)");
    head.note(at(1), a.map(|a| a.0), &verbs(&["code/edit"]), &[], "code/edit(file_path=a.rs)");
    let vocab = vocab();
    let (calls, epochs) = replayable(&head.snapshot(), &vocab, None);
    let made: Vec<&str> = calls.iter().map(|call| vocab.name(call.tool)).collect();
    assert_eq!(made, ["code/read", "web/fetch", "code/edit"], "as she made them");
    let theirs: Vec<Calls> = epochs.into_iter().map(|epoch| epoch.calls).collect();
    assert_eq!(theirs, [Calls::Among(vec![0, 2]), Calls::Span(1..2)], "A's two calls with B's between, and B's one");
    // A turns over at the same stamp: its ended epoch learns from nothing made in it, and B's call by then is known
    head.turn_over(at(1), a, None);
    let ended = head.snapshot().epochs[0];
    let (before, _) = replayable(&head.snapshot(), &vocab, Some(ended));
    assert!(before.is_empty(), "nothing was made before her first epoch began");
}

// what this catches: a reserved head resolved against a vocabulary rebuilt after the act that reserved it: a tool
// id is a place in the vocabulary it was chosen from, so a reorder holds the wrong verb and a shrink reads past
// the end. The verbs her vocabulary still has are held, by name.
#[test]
fn a_reservation_survives_her_vocabulary_being_rebuilt() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, ..) = two_activities();
    for minute in 0..6 {
        head.note(at(minute), a.map(|a| a.0), &verbs(&["web/fetch"]), &[], "web/fetch(url=x)");
    }
    let reserved = names(&head.next(at(6), a, 10_000, &cost()).expect("a call to learn from"), &vocab());
    assert!(reserved.contains(&"web/fetch".to_owned()), "fixture: the last verb of the vocabulary is reserved");
    // while she is in B, her tool set is rebuilt smaller and in another order
    let schema = |name: &str| ToolSchema { name: name.into(), description: format!("{name} does one thing"), tokens: 100 };
    head.set_vocabulary(Vocabulary::new(vec![schema("web/fetch"), schema("commands/help")]).expect("small vocabulary"));
    head.note(at(7), b.map(|b| b.0), &verbs(&["web/fetch"]), &[], "web/fetch(url=y)");
    head.turn_over_reserved(at(8), a);
    let held = head.hold_at(at(9), a).head.expect("A adopted its reservation");
    assert!(held.contains(&"web/fetch".to_owned()) && held.contains(&FINDER.to_owned()), "the verbs she still has, by name: {held:?}");
    assert!(held.iter().all(|verb| verb == "web/fetch" || verb == FINDER), "a verb her tool set lost is not held: {held:?}");
}

// what this catches: the hold and current epoch of a one-off activity kept forever, or an activity she still acts
// in losing its hold.
#[test]
fn an_activity_she_left_long_ago_gives_up_its_hold() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, reads, edits) = two_activities();
    head.turn_over(at(0), a, Some(&reads[..]));
    head.turn_over(at(0), b, Some(&edits[..]));
    head.note(at(1), b.map(|b| b.0), &verbs(&["code/edit"]), &[], "code/edit(file_path=a.rs)");
    let much_later = EpochMs::from_millis(at(0).millis() + 5 * LONG_HALF_LIFE_MS);
    head.note(much_later, a.map(|a| a.0), &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    head.turn_over(much_later, a, Some(&reads[..]));
    let state = head.snapshot();
    assert_eq!(state.holds.iter().map(|hold| hold.activity).collect::<Vec<_>>(), [a], "B's hold went with its last call");
    assert!(state.epochs.iter().all(|start| start.activity == a), "and its epochs");
    assert_eq!(head.hold_at(much_later, a).head, Some(reads), "the activity she is in keeps its hold");
}

// what this catches: an activity's reservation or refused field kept apart from its hold, so they outlive it: a
// room she never returns to keeps them forever, and one she returns to months later adopts a head reserved, and
// is judged stale by a refusal, from before she left. All of it goes together, whichever verb meets it first.
#[test]
fn an_activity_she_returns_to_after_the_horizon_starts_as_a_first_visit() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, ..) = two_activities();
    head.note(at(1), a.map(|a| a.0), &verbs(&["code/read"]), &["web/fetch".to_owned()], "code/read(file_path=a.rs)");
    head.next(at(2), a, 10_000, &cost()).expect("A reserved a head");
    let lacked = Unmet { verb: "work/note".into(), field: "type".into() };
    head.refused_for(at(2), a, &lacked);
    let much_later = EpochMs::from_millis(at(0).millis() + 5 * LONG_HALF_LIFE_MS);
    head.note(much_later, b.map(|b| b.0), &verbs(&["code/edit"]), &[], "code/edit(file_path=b.rs)");
    assert!(head.snapshot().holds.iter().all(|hold| hold.activity == b), "B's act alone retired A: no turnover was needed");
    // her return to A turns over at once: nothing from before she left is adopted
    head.turn_over_reserved(much_later, a);
    assert_eq!((head.hold_at(much_later, a).head, head.hold_at(much_later, a).tail, head.hold_at(much_later, a).any_unmet(|_| true)), (None, Vec::new(), false), "a first visit: static surface, empty tail, nothing refused");
}

// what this catches: an activity dated by nothing: one refusal or one loaded verb there, no call, act or turnover
// after, and its hold either retired at once (the refusal lost before her next act) or kept forever.
#[test]
fn an_activity_she_left_before_her_first_call_there_is_dated_by_her_first_touch() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, b, ..) = two_activities();
    let lacked = Unmet { verb: "work/note".into(), field: "type".into() };
    head.refused_for(at(1), a, &lacked);
    head.note(at(2), b.map(|b| b.0), &verbs(&["code/edit"]), &[], "code/edit(file_path=b.rs)");
    assert!(head.hold_at(at(9), a).any_unmet(|unmet| *unmet == lacked), "B's act a minute later leaves A's refusal for A's next act");
    let much_later = EpochMs::from_millis(at(0).millis() + 5 * LONG_HALF_LIFE_MS);
    head.note(much_later, b.map(|b| b.0), &verbs(&["code/edit"]), &[], "code/edit(file_path=b.rs)");
    assert!(!head.hold_at(much_later, a).any_unmet(|_| true) && head.snapshot().holds.iter().all(|hold| hold.activity == b), "past the horizon A is gone whole");
}

// what this catches: a read that does not retire: she comes back to an activity past the horizon and nothing else
// has touched her head (no call, no reservation because her act cost is unmeasured, no turnover), so the first
// surface built for her there is the head and tail of months ago.
#[test]
fn her_first_read_on_return_is_a_first_visits_with_nothing_else_touching_her_head() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    let (a, _, reads, _) = two_activities();
    head.turn_over(at(0), a, Some(&reads[..]));
    head.note(at(1), a.map(|a| a.0), &verbs(&["commands/help"]), &verbs(&["web/fetch"]), "commands/help(name=web/fetch)");
    head.refused_for(at(1), a, &Unmet { verb: "work/note".into(), field: "type".into() });
    let before = head.hold_at(at(2), a);
    assert_eq!((before.head.as_deref(), before.tail.len(), before.any_unmet(|_| true)), (Some(&reads[..]), 1, true), "fixture: A holds a head, a tail and a refusal");
    let much_later = EpochMs::from_millis(at(0).millis() + 5 * LONG_HALF_LIFE_MS);
    assert_eq!(head.hold_at(much_later, a), Held::default(), "the read itself finds her gone: nothing held, loaded or refused");
    assert!(head.snapshot().holds.is_empty(), "and the hold is retired, not hidden");
}

// what this catches: a row saved before holds were per activity failing to read, or reading with her calls or her
// learned weights lost. Its mind-wide held head and tail are not carried: each activity starts on its static
// surface until its own first turnover.
#[test]
fn a_row_saved_before_holds_were_per_activity_keeps_what_she_learned() {
    let head = ToolHead::default();
    head.set_vocabulary(vocab());
    for minute in 0..3 {
        head.note(at(minute), None, &verbs(&["code/read"]), &[], "code/read(file_path=a.rs)");
    }
    head.turn_over(at(4), None, None);
    let now = head.snapshot();
    let mut old = serde_json::to_value(&now).expect("encode");
    let row = old.as_object_mut().expect("a record");
    row.remove("holds");
    row.insert("held".to_owned(), serde_json::json!(["commands/help", "code/read"]));
    row.insert("loaded".to_owned(), serde_json::json!(["web/fetch"]));
    for epoch in row.get_mut("epochs").and_then(serde_json::Value::as_array_mut).expect("epochs") {
        epoch.as_object_mut().expect("an epoch").remove("activity");
    }
    let read: ToolHeadState = serde_json::from_value(old).expect("an old row reads");
    assert_eq!((&read.uses, &read.model, read.epochs.len()), (&now.uses, &now.model, now.epochs.len()), "her calls, weights and epochs are kept");
    assert!(read.holds.is_empty(), "no activity holds the old mind-wide head");
    let restored = ToolHead::default();
    restored.restore(read);
    assert_eq!(restored.hold_at(at(9), Some(ActivityId(Uuid::from_u128(1)))).head, None, "an activity is static until its own first turnover");
}

// what this catches: a verb found through the finder not loading, or another verb's `name`
// argument loading something. (Its wire aliases resolve through `tool_dialect::resolve_wire_name`,
// whose index the command registrations fill; core's `tool_aliases` tests pin that mapping.)
#[test]
fn only_the_finder_loads_the_verb_it_names() {
    let call = |name: &str, verb: &str| crate::ai::types::ToolCall { id: "t".into(), name: verb.into(), input: serde_json::json!({ "name": name }) };
    assert_eq!(found_by_finder([call("code/read", FINDER)].iter()), verbs(&["code/read"]));
    assert!(found_by_finder([call("x", "code/read")].iter()).is_empty(), "only the finder loads");
}
