#![cfg(test)]

use std::sync::Arc;

use continuum_context::source::Source;

use super::actions::Actions;
use super::notices::Notices;
use crate::cognition::working_memory::WorkingMemory;

/// The one activity these checkpoint tests run in.
const ACTIVITY: continuum_persona_engine::protocol::ActivityId = continuum_persona_engine::protocol::ActivityId(ROOM);
/// The room these tests' acts, thoughts and settlements are made in.
const ROOM: uuid::Uuid = uuid::Uuid::nil();

fn rendered(memory: &WorkingMemory) -> String {
    Actions { memory, persona: uuid::Uuid::nil(), activity: ACTIVITY }.items().iter().map(|item| item.full().text.clone()).collect::<Vec<_>>().join("\n")
}

// what this catches: her action stream going silent or lying about her acts, the three
// honest states the steps ledger held (#151, #414). Zero acts: the explicit
// nothing-has-executed void (an implicit one became a confabulation shelter). An act on
// record: listed, the void gone, and still listed after chatty entries flood the
// working-memory ring (the starvation that showed a 2,863-act citizen one act). Acts whose
// details are gone (a counter restored without records): said so, never denied, and no
// promise that recall can retrieve them.
#[test]
fn her_actions_say_honestly_what_has_executed() {
    let memory = Arc::new(WorkingMemory::new(2));
    assert!(rendered(&memory).contains("nothing has executed yet"));

    memory.record_receipt_in("I ran code/shell(ls) Result: ok", ROOM);
    memory.answers("listed", Some(ROOM));
    memory.record_fact("chose silence — said nothing to the room");
    memory.record_fact("chose silence — said nothing to the room (again)");
    assert!(!memory.has_receipt(), "precondition: the receipt's ring entry aged out");
    let listed = rendered(&memory);
    assert!(listed.contains("[result #1") && listed.contains("code/shell(ls)"), "{listed}");
    assert!(!listed.contains("nothing has executed yet"), "{listed}");

    let earlier = WorkingMemory::new(2);
    let mut snapshot = WorkingMemory::new(2).snapshot();
    snapshot.next_action_seq = 4; // 3 acts happened in the old life, none recorded
    earlier.restore(snapshot);
    let aged = rendered(&earlier);
    assert!(aged.contains("3 steps executed earlier"), "{aged}");
    assert!(!aged.contains("nothing has executed yet"), "denied her real acts: {aged}");
    assert!(!aged.to_lowercase().contains("recall can retrieve"), "{aged}");
}

// what this catches: a deploy costing every resident a cold turn. Her view is checkpointed with
// her working memory, so after a restart it renders the same messages, the bytes the engine's
// saved page holds, instead of a new epoch built from scratch.
#[test]
fn her_view_survives_a_restart_in_her_checkpoint() {
    use continuum_context::view::{Claim, View};

    let memory = WorkingMemory::new(8);
    memory.record_receipt_in("I ran code/list Result: 4 files", ROOM);
    memory.answers("listed", Some(ROOM));
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&actions as &dyn Source<_>], whole).unwrap();
    let rendered = |view: &View<super::ContextMessage>| view.render().map(|m| m.text.clone()).collect::<Vec<_>>();
    let before = rendered(&view);
    memory.keep_view(ACTIVITY, Some(&view));

    let restored = WorkingMemory::new(8);
    restored.restore(memory.snapshot());
    let resumed = restored.take_view(ACTIVITY).expect("the checkpoint carried her view");
    assert_eq!(rendered(&resumed), before);
    assert!(restored.take_view(ACTIVITY).is_none(), "taken once, by the act that resumes it");

    // what this catches: the head re-chosen at a restart while the view resumed (the 5090, 2026-12-03 #2524: Kimi
    // and Sahar diverged at token 1,445, the held schemas at summary, the re-chosen at whole; ~17k tokens each
    // prefilled again). Her held tool set is checkpointed beside her view and resumed once, as it was.
    use crate::cognition::working_memory::held_tools::HeldTools;
    let held = HeldTools {
        names: vec!["code/edit".into(), "work/list".into()],
        levels: vec![1, 2],
        reason: crate::cognition::tool_surface::SurfaceReason::Hands,
        moves: vec!["work/submit".into()],
        waiting: Vec::new(),
        menu: ["code".to_owned()].into_iter().collect(),
        listed: vec!["code/edit".into(), "code/read".into(), "work/list".into()],
    };
    use crate::cognition::working_memory::held_tools::{self, KeptHead};
    let kept = || KeptHead { tools: Some(held.clone()), sent: None };
    let before = memory.replace_head(ACTIVITY, kept());
    assert_eq!(before, Default::default(), "nothing was held before this stream's first head");
    let encoded = serde_json::to_string(&memory.snapshot()).expect("encode");
    let after = WorkingMemory::new(8);
    after.restore(serde_json::from_str(&encoded).expect("decode"));
    assert_eq!(after.kept_head(ACTIVITY), kept(), "her head resumes as she held it, on the stream that held it");
    // read, never removed: a checkpoint before her first act's keep still carries it
    assert_eq!(after.snapshot().heads, vec![(ACTIVITY, kept())], "kept until replaced");
    // what this catches (card 0ca40589; the M5, 2026-12-28 11:59Z): one head kept for the whole mind, so a stream laid
    // under earlier text was sent her newest head at its first bytes and re-read whole (501,438 tokens, shared 2,252).
    // Another stream of hers holds no head of this one's, and keeps its own beside it.
    let other = continuum_persona_engine::protocol::ActivityId(uuid::Uuid::from_u128(7));
    assert_eq!(after.kept_head(other), Default::default(), "another stream never resumes this stream's head");
    let mut turned = held.clone();
    turned.levels = vec![0, 0];
    after.replace_head(other, KeptHead { tools: Some(turned.clone()), sent: None });
    let both = WorkingMemory::new(8);
    both.restore(serde_json::from_str(&serde_json::to_string(&after.snapshot()).expect("encode")).expect("decode"));
    assert_eq!(both.kept_head(ACTIVITY), kept(), "each stream resumes the head IT was sent");
    assert_eq!(both.kept_head(other).tools, Some(turned));
    // what this catches (Codex's review of 7ace2cedcb): a refused first act rolling a stream back to "no head" and
    // leaving an empty entry that every later checkpoint writes. A head that holds nothing is no entry.
    let rolled = both.replace_head(other, KeptHead::default());
    assert!(rolled.tools.is_some(), "the rollback returns what the stream held");
    assert_eq!(both.snapshot().heads, vec![(ACTIVITY, kept())], "the emptied stream is gone from her checkpoint");
    // a checkpoint written before any head was kept still loads, her heads chosen afresh
    let listed = "\"listed\":[\"code/edit\",\"code/read\",\"work/list\"]}";
    let end = format!("{listed},\"sent\":null}}]]");
    let start = encoded.find(",\"heads\":").expect("kept");
    let stop = encoded.find(&end).expect("its end") + end.len();
    let older = format!("{}{}", &encoded[..start], &encoded[stop..]);
    assert!(!older.contains("\"heads\""), "the fixture is the older shape");
    let before_head = WorkingMemory::new(8);
    before_head.restore(serde_json::from_str(&older).expect("an older checkpoint never refuses her"));
    assert_eq!(before_head.kept_head(ACTIVITY), Default::default());
    // what this catches: a held head written before its menu's verbs were held failing the whole checkpoint (her
    // views, receipts and private part with it). It is derived: dropped, her heads chosen afresh, her memory kept.
    let unlisted = encoded.replace(&format!(",{listed}"), "}");
    assert!(!unlisted.contains("\"listed\""), "the fixture is the head's older shape");
    let before_listed = WorkingMemory::new(8);
    before_listed.restore(serde_json::from_str(&unlisted).expect("heads that no longer decode never refuse her"));
    assert_eq!(before_listed.kept_head(ACTIVITY), Default::default());
    assert!(before_listed.snapshot().heads.is_empty());
    // what this catches (the migration, card 0ca40589): a checkpoint written before heads were kept per stream holds
    // ONE head for the mind. Dropped, every stream's head is re-chosen at the deploy and every stream of every mind
    // re-reads whole; seated on each stream whose view the checkpoint kept, a stream holding that text resumes warm.
    // Heads kept per stream are never overridden by it, and the older key decodes without refusing her.
    let streams = [ACTIVITY, other];
    let seated = held_tools::restored(Default::default(), kept(), streams.iter().copied());
    assert_eq!(seated.get(&ACTIVITY), Some(&kept()));
    assert_eq!(seated.get(&other), Some(&kept()), "the one head seats every stream the checkpoint kept a view of");
    let own = held_tools::restored([(other, KeptHead { tools: None, sent: None })].into_iter().collect(), kept(), streams.iter().copied());
    assert_eq!((own.len(), own.get(&ACTIVITY)), (1, None), "heads kept per stream are the record: the one head is not read");
    let one = format!("{},\"held_tools\":{}{}", &encoded[..start], serde_json::to_string(&held).expect("encode"), &encoded[stop..]);
    let migrated = WorkingMemory::new(8);
    migrated.restore(serde_json::from_str(&one).expect("the older shape decodes"));
    assert!(migrated.snapshot().held_tools.is_none(), "read once and never written again");
}

// what this catches: the 2026-10-31 M5 outage. #5639 added `level` to the view's events, so every
// resident's checkpoint (written by the build before) failed to decode and registration refused all
// four for 32 minutes. A real view with only its `level` fields removed must be dropped (it is
// derived) while everything authoritative restores and saves again; a corrupt AUTHORITATIVE field
// must still refuse (Codex on #5659).
#[test]
fn a_view_from_an_older_build_is_dropped_and_authoritative_state_survives() {
    use continuum_context::view::{Claim, View};
    use crate::cognition::working_memory::VolatileSnapshot;

    let memory = WorkingMemory::new(8);
    memory.record_receipt_in("I ran code/list Result: 4 files", ROOM);
    memory.answers("listed the four files", Some(ROOM));
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&actions as &dyn Source<_>], whole).unwrap();
    memory.keep_view(ACTIVITY, Some(&view));
    // Text, never `serde_json::Value`: the view's element ids are u128, which a Value cannot hold.
    let good = serde_json::to_string(&memory.snapshot()).expect("encode");

    // The older build's shape: the same real view, its `level` pairs removed and nothing else.
    let (head, view_and_rest) = good.split_at(good.find("\"context_views\":").expect("the checkpoint carries her views"));
    let mut older_view = view_and_rest.to_owned();
    let mut stripped = 0;
    for variant in ["Full", "Summary", "Pointer", "Folded"] {
        for pattern in [format!("\"level\":\"{variant}\","), format!(",\"level\":\"{variant}\"")] {
            stripped += older_view.matches(pattern.as_str()).count();
            older_view = older_view.replace(pattern.as_str(), "");
        }
    }
    assert!(stripped > 0, "the fixture reproduces the missing-level view");
    let older = format!("{head}{older_view}");

    let snap: VolatileSnapshot = serde_json::from_str(&older).expect("an older view never refuses the checkpoint");
    let restored = WorkingMemory::new(8);
    restored.restore(snap);
    assert!(restored.take_view(ACTIVITY).is_none(), "the stale view is dropped: her next act opens a new epoch");
    assert!(restored.has_receipt(), "her newest result survives");
    let settled = |m: &WorkingMemory| m.recent_entries().iter().any(|entry| entry.text.contains("listed the four files"));
    assert!(settled(&restored), "her settlement survives");

    // A VALID view (u128 ids and all) still restores whole: the derived decoder is lossless.
    let current: VolatileSnapshot = serde_json::from_str(&good).expect("the current view decodes");
    let resumed = WorkingMemory::new(8);
    resumed.restore(current);
    assert!(resumed.take_view(ACTIVITY).is_some(), "a view that decodes is kept");

    // The next save keeps every authoritative field and carries no view until she renders one.
    let saved = serde_json::to_string(&restored.snapshot()).expect("encode");
    assert!(!saved.contains("\"context_view\"") && !saved.contains("\"context_views\""), "no view rides a save she rendered none for");
    let again = WorkingMemory::new(8);
    again.restore(serde_json::from_str(&saved).expect("the repaired save decodes"));
    assert!(again.has_receipt() && settled(&again), "authoritative state survives the repaired save");

    // A corrupt authoritative field is still refused: only the derived view is forgiven.
    let corrupt = good.replacen("\"next_action_seq\":", "\"next_action_seq\":\"not a number\",\"_was\":", 1);
    assert!(serde_json::from_str::<VolatileSnapshot>(&corrupt).is_err());
}

// what this catches (Cormac on #5255): a result kept in memory but never saved under a handle
// collapsing at a turnover to its one-line ledger head, which nothing can reopen (goal 7). Its
// collapsed form is the whole result, so the view can only keep it, never cut it.
#[test]
fn an_unsaved_result_never_collapses_to_a_line_nothing_reopens() {
    let memory = WorkingMemory::new(8);
    memory.record_receipt_in("I ran code/shell(cat Cargo.toml) Result: [package] name = \"x\"", ROOM);
    memory.answers("read the manifest", Some(ROOM));
    let (acts, _) = memory.action_renderings();
    let act = acts.last().expect("the act is on record");
    assert!(act.stored.is_none(), "an unsaved result is resident: nothing to load");
    assert!(act.full.contains("name = \"x\""), "{}", act.full);
    assert_eq!(act.pointer, act.full, "an unsaved result's pointer is the result itself");
}

// what this catches (FOCUS-CONTRACT rule 7, FLOW §2d): RAM storage deciding what she sees. A
// result's body evicted from RAM for its handle left only its pointer in her view, so the RAM
// bound was a visibility bound. Evicted, it is priced at its whole (`stored`) and loaded back
// whole when the allocation grants it, labelled exactly as it read resident.
#[test]
fn an_evicted_result_is_still_seen_whole_through_its_stored_level() {
    // It saves through the production store: the class is the test fixture's, never ~/.continuum.
    crate::cognition::result_store::prepare_store_fixture();
    let persona = uuid::Uuid::new_v4();
    let memory = WorkingMemory::new(8);
    let body = "a line of the evicted result\n".repeat(400);
    let pin = crate::cognition::result_store::LivePin::new();
    memory.record_receipt_typed(&[], &body, Some(ROOM), pin.retain(persona, &body));
    memory.record_receipt_typed(&[], "the newest stays resident", Some(ROOM), pin.retain(persona, "the newest stays resident"));
    let (before, _) = memory.action_renderings();
    let resident_whole = before.first().map(|act| act.full.clone()).expect("test: the first act");
    memory.evict_resident_results_over(1, &|_, _| true);
    let (acts, _) = memory.action_renderings();
    let act = acts.first().cloned().expect("test: the first act");
    let (seq, full, pointer, stored) = (act.seq, act.full, act.pointer, act.stored);
    let (chars, _) = stored.expect("evicted to its handle and priced");
    assert_eq!(full, pointer, "what stays resident is its pointer");
    assert_eq!(chars, resident_whole.chars().count(), "priced at exactly the whole it rendered");
    let source = super::actions::Actions { memory: &memory, persona, activity: ACTIVITY };
    let item = continuum_context::source::Source::items(&source)
        .into_iter()
        .find(|item| item.key() == seq.to_string())
        .expect("test: the act's item");
    assert_eq!(item.whole_cost(&continuum_context::cost::Chars), chars);
    let whole = continuum_context::source::whole(&source, item);
    assert_eq!(whole.text, resident_whole, "loaded back whole, exactly as it read resident");
}

// what this catches: her substrate's notices re-rendered as new text on every act. They were one
// block after her view, ~3.6k chars re-prefilled per act though almost none of it changed
// (Benchy and Aiko on the M5, 2026-10-24). As items, an act with the same notices appends
// nothing, a new notice appends only itself, and a condition that ended is retired from her view
// instead of reading as still holding until the next turnover.
#[test]
fn her_notices_append_once_and_an_ended_one_is_retired() {
    use continuum_context::view::{Claim, View};

    let memory = WorkingMemory::new(8);
    memory.pin_fact("hands", "[hands] your hands stand in the card's checkout");
    memory.record_fact("[rebuilt] the substrate was rebuilt while you were away");
    let notices = Notices { memory: &memory, persona: uuid::Uuid::nil() };
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&notices as &dyn Source<_>], whole).unwrap();
    let text = |view: &View<super::ContextMessage>| view.render().map(|m| m.text.clone()).collect::<Vec<_>>().join("\n");
    assert!(text(&view).contains(crate::cognition::framing_echo::NOTICES_HEADER), "the framing that says these are not her words");

    assert_eq!(view.advance(&[&notices as &dyn Source<_>]).chars, 0, "the same notices append nothing");

    memory.record_fact("chose silence — said nothing to the room");
    let grew = view.advance(&[&notices as &dyn Source<_>]);
    assert_eq!(grew.items, 1, "only the new notice is appended");

    memory.unpin_fact("hands");
    let before = text(&view);
    view.advance(&[&notices as &dyn Source<_>]);
    let after = text(&view);
    assert!(after.starts_with(&before) && after.contains("[ended] the notice pin/hands"), "{after}");
    assert_eq!(view.advance(&[&notices as &dyn Source<_>]).chars, 0, "retired once");

    memory.pin_fact("hands", "[hands] your hands stand in the card's checkout again");
    assert!(memory.ended_notice_keys().is_empty(), "pinned again, it is no longer ended");
}

// what this catches: a thought re-rendered by the act's budget, so the view appends every
// unchanged thought again on every act. Cut to a share of the served window, the same thought
// rendered 1,284 chars on one act and 1,445 on the next (Benchy on the M5, 2026-10-24, ~7k chars
// of unchanged thoughts re-prefilled per act). Its item must not depend on the window: how much
// of it she reads is the one allocation's call at an epoch start.
#[test]
fn a_thought_renders_the_same_whatever_the_served_window() {
    use super::thoughts::Thoughts;

    let memory = WorkingMemory::new(8);
    memory.record(&"a long line of reasoning about the failing test. ".repeat(80), uuid::Uuid::nil());
    let render = |memory: &WorkingMemory| {
        Thoughts { memory, persona: uuid::Uuid::nil(), activity: ACTIVITY }.items().into_iter().map(|item| item.full().text.clone()).collect::<Vec<_>>()
    };
    let narrow = render(&memory);
    assert_eq!(render(&memory), narrow, "the window changed and the thought's rendering did not");
}

// what this catches: her floor growing with every act she ever took (Aris, the M5, 2026-10-29:
// 95 pointers at ~190 chars before anything whole fit). Her oldest acts fold into ONE line that
// names the first and last #n, how many, and how one reopens (tool/output act=<n>), never a list
// of ids. The banner stands ahead of the run (the view never folds a standing head), so the
// run is acts alone; a run whose keys are not act numbers names nothing rather than a guess.
// The verb is the command's real NAME, rendered from its typed `TOOL_OUTPUT` (the literal here
// pins what she reads; the type pins that she holds it).
#[test]
fn her_folded_acts_name_their_range_and_count_in_one_line() {
    let memory = WorkingMemory::new(2);
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let item = |key: &str| {
        let id = super::element(uuid::Uuid::nil(), super::Producer::Act, key.as_bytes());
        continuum_context::source::Item::whole(id, continuum_context::cause::Cause::Unrecorded, key, super::ContextMessage::user(format!("act {key}")))
    };
    let run: Vec<_> = (3200..=3330).map(|seq: u64| item(&seq.to_string())).collect();
    let Some(block) = actions.fold(&run) else { panic!("a run with acts folds") };
    assert_eq!(block.text, "[actions #3200-#3330: 131 earlier acts folded; reopen one by its #n, e.g. tool_output({\"act\":3200})]");
    assert!(actions.fold(&[item("banner")]).is_none(), "a run that is not acts names nothing");
}

// what this catches: her newest thought dropped or cut when her thoughts outgrow their grant, or
// a level chosen by the source instead of the allocation. Each thought is its own item with its
// levels: a start that grants less than all of them shows her newest whole and the older ones at
// the level the grant affords (their summary or pointer), and a start that grants every whole
// shows every one whole.
#[test]
fn her_newest_thought_is_whole_and_the_allocation_levels_the_older_ones() {
    use continuum_context::view::{Claim, Level, View};
    let memory = WorkingMemory::new(2);
    for n in 0..12 {
        memory.record(&format!("thought {n}: {}", "weighing the parser branch and its index. ".repeat(30)), uuid::Uuid::nil());
    }
    let newest = "thought 12: so the fix is at checks.py:118, include the index in the label";
    memory.record(newest, uuid::Uuid::nil());
    let thoughts = super::thoughts::Thoughts { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let levels = |grant: &dyn Fn(&[Claim]) -> Vec<usize>| {
        let (view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&thoughts as &dyn Source<_>], grant).unwrap(); // unwrap: one grant per claim cannot mismatch
        let text = view.render().map(|m: &super::ContextMessage| m.text.clone()).collect::<Vec<_>>().join("\n");
        (text, view.receipt().items.into_iter().map(|item| item.level).collect::<Vec<Level>>())
    };
    let (text, tight) = levels(&|claims: &[Claim]| claims.iter().map(|claim| claim.newest + claim.floor).collect());
    assert!(text.contains(newest), "her newest thought is whole: {text}");
    let (_, roomy) = levels(&|claims: &[Claim]| claims.iter().map(|claim| claim.full).collect());
    assert!(roomy.iter().all(|level| *level == Level::Full), "a grant of every whole shows every one whole: {roomy:?}");
    // Counted, never read off one label: her banner has one level (its pointer is itself), which a walk that
    // named it a pointer once let pass while every older thought left her view.
    let whole = |levels: &[Level]| levels.iter().filter(|level| **level == Level::Full).count();
    assert!(whole(&tight) < whole(&roomy), "a tight grant shows fewer thoughts whole: {tight:?} against {roomy:?}");
}

// what this catches (Cormac on #5782): a restore reordering her interior chain. Her thoughts kept
// their occurrences while ring entries were renumbered after them, so after a restart she read
// "so the fix is X" before the "failed" settlement that preceded it. One checkpointed sequence:
// the restored chain has the same items, keys, ids and order.
#[test]
fn a_restore_keeps_her_thoughts_and_settlements_in_order_under_the_same_keys() {
    use super::thoughts::Thoughts;
    let memory = WorkingMemory::new(8);
    memory.record("checking the parser branch", uuid::Uuid::nil());
    memory.answers("the regression tests failed", Some(ROOM));
    memory.record("so the fix is at checks.py:118", uuid::Uuid::nil());
    memory.answers("the regression tests passed", Some(ROOM));
    let chain = |memory: &WorkingMemory| {
        Thoughts { memory, persona: uuid::Uuid::nil(), activity: ACTIVITY }.items().into_iter().map(|item| (item.key().to_owned(), item.id(), item.full().text.clone())).collect::<Vec<_>>()
    };
    let before = chain(&memory);
    let restored = WorkingMemory::new(8);
    restored.restore(memory.snapshot());
    assert_eq!(chain(&restored), before, "same items, keys, ids and order after the restore");
    let order: Vec<String> = before.into_iter().map(|(_, _, text)| text).collect();
    let at = |needle: &str| order.iter().position(|text| text.contains(needle));
    assert!(at("failed") < at("so the fix") && at("so the fix") < at("passed"), "{order:?}");
}

// what this catches (Cormac on #5782): a thought log that never sheds, growing her RAM and her
// checkpoint for her whole life. Her older thoughts are saved and shed to their handles by the
// one shed verb her results take; her newest stays resident; a shed thought is still seen whole
// (loaded through its handle) and her checkpoint carries its handle, not its body.
#[test]
fn an_older_thought_sheds_to_its_handle_and_is_still_seen_whole() {
    use super::thoughts::Thoughts;
    crate::cognition::result_store::prepare_store_fixture();
    let persona = uuid::Uuid::new_v4();
    let memory = WorkingMemory::new(8);
    let older = format!("weighing the parser branch {}", "and its index ".repeat(200));
    memory.record(&older, uuid::Uuid::nil());
    memory.record("so the fix is at checks.py:118", uuid::Uuid::nil());
    let whole = |memory: &WorkingMemory| {
        let thoughts = Thoughts { memory, persona, activity: ACTIVITY };
        thoughts.items().into_iter().map(|item| continuum_context::source::whole(&thoughts, item).text).collect::<Vec<_>>()
    };
    let resident = whole(&memory);
    memory.save_unsaved_thoughts(persona);
    memory.evict_resident_results_over(0, &|_, _| true);
    let records = memory.thoughts();
    assert!(matches!(records[0].body, crate::cognition::working_memory::ThoughtBody::Shed { .. }), "the older thought is shed to its handle");
    assert!(records[1].text().is_some(), "her newest thought stays resident");
    assert_eq!(whole(&memory), resident, "she sees it whole exactly as before the shed");
    let snapshot = memory.snapshot();
    assert!(matches!(snapshot.thoughts[0].body, crate::cognition::working_memory::ThoughtBody::Shed { .. }), "the checkpoint carries its handle, not its body");
}

// what this catches: a repeated settlement collapsing into the earlier one because thoughts were
// keyed by their text: she settled passed, failed, passed and her view read passed once and
// failed once, so her latest state looked like "failed" (found porting e731576c, 2026-10-31).
// Each settlement is its own occurrence, in order.
#[test]
fn a_repeated_settlement_reaches_her_view_as_its_own_occurrence() {
    use continuum_context::view::{Claim, View};
    let memory = WorkingMemory::new(8);
    let thoughts = super::thoughts::Thoughts { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&thoughts as &dyn Source<_>], whole).unwrap(); // unwrap: one grant per claim cannot mismatch
    for state in ["passed", "failed", "passed"] {
        memory.answers(&format!("all regression tests {state}"), Some(ROOM));
        view.advance(&[&thoughts as &dyn Source<_>]);
    }
    let text = view.render().map(|m: &super::ContextMessage| m.text.clone()).collect::<Vec<_>>().join("\n");
    assert_eq!(text.matches("tests passed").count(), 2, "{text}");
    assert!(text.rfind("tests passed") > text.rfind("tests failed"), "her latest settlement reads last: {text}");
}

// what this catches: invariant 4 left unreachable from her real acts (a correct view rule no
// producer feeds). Two `read_file` calls of one path with one result, recorded the way the act
// seam records them, reach her view as the whole once and then "repeat of #1": the alias resolves
// to `code/read`, whose descriptor declares it observes. Two identical `code/write` calls, which
// declare no effect, both arrive whole (an undeclared effect authorizes nothing; Codex).
#[test]
fn her_unchanged_reread_reaches_her_view_as_a_repeat_and_an_undeclared_act_never_does() {
    use crate::cognition::act_observe::test_support::act;
    use continuum_context::view::{Claim, View};

    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let body = "fn parse(&mut self) -> Result<Tree, Error> { self.step()?; }\n".repeat(40);
    let memory = WorkingMemory::new(8);
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&actions as &dyn Source<_>], whole).unwrap(); // unwrap: one grant per claim cannot mismatch
    let unsaved = || crate::ai::types::ResultCustody::Unsaved;
    // Each act settles before the next, as her turn does: an act still in flight rides whole
    // after her view, so it enters the actions stream once it is settled.
    memory.record_receipt_typed(&[act("read_file", Some("src/parse.rs"))], &body, Some(ROOM), unsaved());
    memory.answers("read", Some(ROOM));
    assert_eq!(view.advance(&[&actions as &dyn Source<_>]).repeats, 0);
    memory.record_receipt_typed(&[act("read_file", Some("src/parse.rs"))], &body, Some(ROOM), unsaved());
    memory.answers("read again", Some(ROOM));
    assert_eq!(view.advance(&[&actions as &dyn Source<_>]).repeats, 1);
    let text = view.render().map(|m: &super::ContextMessage| m.text.clone()).collect::<Vec<_>>().join("\n");
    assert_eq!(text.matches(body.as_str()).count(), 1, "the whole arrives once");
    assert!(text.contains(r#"repeat of #1, outcome unchanged; reopen with tool_output({"act":1})]"#), "{text}");

    let memory = WorkingMemory::new(8);
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&actions as &dyn Source<_>], whole).unwrap(); // unwrap: one grant per claim cannot mismatch
    for _ in 0..2 {
        memory.record_receipt_typed(&[act("code/write", Some("src/parse.rs"))], "wrote 40 lines", None, unsaved());
        memory.answers("wrote", Some(ROOM));
        assert_eq!(view.advance(&[&actions as &dyn Source<_>]).repeats, 0, "an undeclared act is never a repeat");
    }

    // Card 7d7b1ace: the read-only verbs declare it too. `git_status` resolves to `code/git/status`,
    // declared through action_command!'s `effect:` clause, so an unchanged status is a repeat.
    let memory = WorkingMemory::new(8);
    let actions = Actions { memory: &memory, persona: uuid::Uuid::nil(), activity: ACTIVITY };
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&actions as &dyn Source<_>], whole).unwrap(); // unwrap: one grant per claim cannot mismatch
    let status = "On branch main\nnothing to commit, working tree clean\n".repeat(20);
    let mut repeats = 0;
    for _ in 0..2 {
        memory.record_receipt_typed(&[act("git_status", None)], &status, Some(ROOM), unsaved());
        memory.answers("checked", Some(ROOM));
        repeats += view.advance(&[&actions as &dyn Source<_>]).repeats;
    }
    assert_eq!(repeats, 1, "an unchanged status, asked again, arrives as a repeat");
}

// what this catches: the facts that re-prefilled her tail every act (the M5, 2026-11-06), and a
// fact kept as if it still held. As items of her view a fact that holds unchanged appends nothing,
// one that stops holding is ended once, and a perception the system spoke into her room is an
// event: it stays what happened.
#[test]
fn her_facts_append_once_end_when_they_stop_and_her_perceived_events_stay() -> Result<(), continuum_context::view::GrantMismatch> {
    use super::facts::{Fact, Facts};
    use continuum_context::view::{Claim, View};

    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let bounds = || Fact::state("context_bounds", "[context] 3 input turns were available".to_owned());
    let mut facts = Facts { persona: uuid::Uuid::nil(), facts: vec![bounds(), Fact::state("own_repetition", "[pattern] I said that twice".to_owned())] };
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), &[&facts as &dyn Source<_>], whole)?;
    let text = |view: &View<super::ContextMessage>| view.render().map(|m| m.text.clone()).collect::<Vec<_>>().join("\n");
    assert_eq!(view.advance(&[&facts as &dyn Source<_>]).items, 0, "unchanged facts append nothing");
    facts.facts = vec![bounds(), Fact::event("e1", "[board] card 1b23 moved to review".to_owned())];
    view.advance(&[&facts as &dyn Source<_>]);
    let now = text(&view);
    assert!(now.ends_with("[board] card 1b23 moved to review\n[own repetition: no longer observed]"), "the event, then the fact that stopped:\n{now}");
    facts.facts = vec![bounds()];
    view.advance(&[&facts as &dyn Source<_>]);
    let later = text(&view);
    assert_eq!(later.matches("no longer observed").count(), 1, "ended once, and the event is never ended:\n{later}");
    assert_eq!(later.matches("[context] 3").count(), 1, "{later}");
    Ok(())
}

/// Focus (THE-WHOLE-MIND.md §7) checkpoint tests: her views are per activity, never shared, never
/// guessed onto an activity, and her private views stay in her sealed part (Codex on the step 2 cut).
mod activity_views {
    use super::*;
    use continuum_context::cause::{Cause, ElementId, Origin};
    use continuum_context::perceived::Visibility;
    use continuum_context::source::Item;
    use continuum_context::view::{Claim, View};
    use continuum_persona_engine::protocol::ActivityId;

    use crate::cognition::working_memory::VolatileSnapshot;

    /// One item, shared or private.
    struct Said(&'static str, Visibility);

    impl Source<super::super::ContextMessage> for Said {
        fn name(&self) -> &str {
            "said"
        }
        fn priority(&self) -> u8 {
            5
        }
        fn items(&self) -> Vec<Item<super::super::ContextMessage>> {
            vec![Item::whole(ElementId::of(&[self.0.as_bytes()]), Cause::Root(Origin::External), self.0, super::super::ContextMessage::user(self.0.to_owned())).with_visibility(self.1)]
        }
        fn fold(&self, _: &[Item<super::super::ContextMessage>]) -> Option<super::super::ContextMessage> {
            None
        }
    }

    fn view_of(text: &'static str, visibility: Visibility) -> crate::cognition::working_memory::ContextView {
        let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
        View::start(&continuum_context::cost::Chars, Vec::new(), &[&Said(text, visibility) as &dyn Source<_>], whole).expect("a view starts").0
    }

    fn texts(view: &crate::cognition::working_memory::ContextView) -> Vec<String> {
        view.render().map(|m| m.text.clone()).collect()
    }

    const A: ActivityId = ActivityId(uuid::Uuid::from_u128(0xA));
    const B: ActivityId = ActivityId(uuid::Uuid::from_u128(0xB));

    // what this catches: one view for every activity she is in, so every activity's thoughts, results and
    // boards piled into each prompt (the M5, 2026-12-02 checkpoints: Aris 259k chars, Atlas 559k). Two
    // activities keep two views through a checkpoint, each restored to its own activity only.
    #[test]
    fn each_activity_keeps_its_own_view_through_a_checkpoint() {
        let memory = WorkingMemory::new(8);
        memory.keep_view(A, Some(&view_of("in A: the parser test fails", Visibility::Shared)));
        memory.keep_view(B, Some(&view_of("in B: review PR 6342", Visibility::Shared)));
        let restored = WorkingMemory::new(8);
        restored.restore(memory.snapshot());
        assert_eq!(texts(&restored.take_view(A).expect("A's view")), ["in A: the parser test fails"]);
        assert_eq!(texts(&restored.take_view(B).expect("B's view")), ["in B: review PR 6342"]);
    }

    // what this catches (Codex on the Focus cut): the one view a checkpoint from before activities held,
    // bound to a guessed activity. It can mix rooms, private speech included, and nothing proves who
    // owned it: it is dropped, never bound, and her history (acts, settlements) restores whole.
    #[test]
    fn a_single_view_from_before_activities_is_dropped_never_bound() {
        let memory = WorkingMemory::new(8);
        memory.record_receipt_in("I ran code/list Result: 4 files", ROOM);
        memory.answers("listed the four files", Some(ROOM));
        // The older shape: one `context_view` at the snapshot's top level, no views by activity.
        let view = serde_json::to_string(&view_of("from before activities", Visibility::Shared)).expect("encode the view");
        let current = serde_json::to_string(&memory.snapshot()).expect("encode");
        assert!(current.starts_with('{') && !current.contains("\"context_views\""));
        let older = format!("{{\"context_view\":{view},{}", &current[1..]);
        let snap: VolatileSnapshot = serde_json::from_str(&older).expect("an older checkpoint never refuses");
        let restored = WorkingMemory::new(8);
        restored.restore(snap);
        assert!(restored.take_view(A).is_none() && restored.take_view(B).is_none(), "bound to no activity");
        assert!(restored.has_receipt(), "her history restores whole");
    }

    // what this catches (Codex on the Focus cut): a private view's bytes reaching the shared checkpoint or
    // another activity. A view holding private speech rides her sealed private part whole; the shared part
    // keeps only shared views, and merging puts each back under its own activity.
    #[test]
    fn a_private_view_rides_her_sealed_part_and_returns_to_its_activity() {
        let memory = WorkingMemory::new(8);
        memory.keep_view(A, Some(&view_of("in A: shared", Visibility::Shared)));
        memory.keep_view(B, Some(&view_of("in B: my private thought", Visibility::Private)));
        let mut snap = memory.snapshot();
        let part = snap.split_private(|_| false).expect("a private view makes a private part");
        let shared = serde_json::to_string(&snap).expect("encode");
        assert!(!shared.contains("my private thought"), "no private bytes in the shared checkpoint");
        snap.merge_private(part);
        let restored = WorkingMemory::new(8);
        restored.restore(snap);
        assert_eq!(texts(&restored.take_view(B).expect("B's view")), ["in B: my private thought"]);
        assert_eq!(texts(&restored.take_view(A).expect("A's view")), ["in A: shared"]);
    }

    // what this catches (the M5, 2026-12-02 checkpoints: her own thoughts 52% of Aris's 259k-char view,
    // 44% of Atlas's 559k, from every activity she was in): her memory piled into every view. A view of
    // activity A shows A's thoughts, settlements and acts only; B's are B's view's.
    #[test]
    fn a_view_shows_only_its_own_activitys_thoughts_and_acts() {
        let (room_a, room_b) = (A.0, B.0);
        let memory = WorkingMemory::new(8);
        memory.record("in A: the parser branch decides it", room_a);
        memory.record("in B: the review wants a test", room_b);
        memory.record_receipt_in("I ran code/read parse.rs", room_a);
        memory.record_receipt_in("I ran work/get 6342", room_b);
        memory.answers("A: fixed at checks.py:118", Some(room_a));
        let render = |activity| {
            let streams = super::super::MemoryStreams::of(&memory, uuid::Uuid::nil(), activity);
            let texts: Vec<String> = streams.thoughts.items().into_iter().chain(streams.actions.items()).map(|item| item.full().text.clone()).collect();
            texts.join("\n")
        };
        let (a, b) = (render(A), render(B));
        assert!(a.contains("in A: the parser branch") && a.contains("code/read parse.rs") && a.contains("checks.py:118"), "{a}");
        assert!(!a.contains("in B:") && !a.contains("work/get 6342"), "A's view holds nothing of B's: {a}");
        assert!(b.contains("in B: the review") && b.contains("work/get 6342") && !b.contains("in A:"), "{b}");
    }
}
