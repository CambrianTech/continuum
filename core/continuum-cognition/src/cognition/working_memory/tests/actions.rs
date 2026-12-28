#![cfg(test)]
use super::*;

// what this catches: THE starvation fix — a large tool result comes back to the mind
// in FULL (so it can count/read/scan it), while the rolling trail keeps only the head
// (byte-stable proprioception). Older acts drop to head-only; a fresh act's full result
// replaces the prior. This is why a persona reading a 130-line file can now answer about
// the whole file instead of looping on the doc-comment head.
#[tokio::test]
async fn latest_action_returns_full_result_trail_keeps_its_call_line() {
    let wm = Arc::new(WorkingMemory::new(8));
    let big = format!("line0\n{}", "x".repeat(5_000));
    let read = crate::cognition::act_observe::test_support::act("code/read", Some("src/a.rs"));
    wm.record_receipt_typed(&[read], &big, None, crate::ai::types::ResultCustody::Unsaved);

    // The full result is available whole.
    let (seq, full) = wm.last_action_full().expect("latest act kept");
    assert_eq!(seq, 1);
    assert_eq!(
        full, big,
        "the mind gets the WHOLE result, not a truncated stub"
    );

    // The rolling trail carries the act's call line, never a cut of its result: what she did,
    // stable across acts (KV-stable proprioception); the result is whole in its record.
    let trail = wm.recent();
    assert_eq!(trail, ["[action #1] code/read(file_path=src/a.rs)"]);

    // The full result is PINNED by the message builder (#392) as its own durable
    // trailing block — it is no longer part of the evictable faculty bid.
    let pinned = wm
        .pinned_active_result_block()
        .expect("the whole result is pinned for the mind");
    assert!(
        pinned.contains("Full result of your most recent action (#1; room unrecorded; operation code/read):"),
        "the whole result reaches the mind"
    );
    assert!(
        pinned.contains(&"x".repeat(5_000)),
        "and it's the FULL body"
    );

    // A second act replaces the full slot; the first survives only as a trail head.
    wm.record_receipt("small follow-up");
    let (seq2, _) = wm.last_action_full().unwrap();
    assert_eq!(seq2, 2, "latest-full tracks the most recent act");
}

// what this catches: a consumer re-cut (the #392 pinned-block clip until 2026-10-12). The
// producer fits a result (`spill::LivePin::whole_or_handle`: whole, or its handle, or whole with
// a failed save said first); working memory shows exactly that, never a head of it,
// even when it is over the window's share.
#[tokio::test]
async fn the_pinned_result_is_what_the_producer_handed_over_never_re_cut() {
    let wm = Arc::new(WorkingMemory::new(8));
    // Larger than any share of any served window a working memory used to cut to.
    let over_share = "z".repeat(1 << 20);
    wm.record_receipt(&over_share);
    let pinned = wm
        .pinned_active_result_block()
        .expect("the result surfaces");
    assert!(pinned.ends_with(&over_share), "whole, as handed over");
}

// what this catches: #139/#165 — the FULL action result rides in the prompt only while
// the mind is inside the act→observe loop (active). Once the persona SETTLES (speaks),
// the raw result has done its "what next" job and drops out of the prompt so a 2k-token
// code/tree dump stops re-prefilling on every subsequent conversational turn. The trail
// HEAD survives (proprioception), and a NEW act re-activates the full channel.
#[tokio::test]
async fn full_result_drops_out_after_the_persona_settles_but_a_new_act_reactivates() {
    let wm = Arc::new(WorkingMemory::new(8));
    // Truncation bounds are fractions of a LIVE window now; an unknown-window memory
    // is unbounded by contract, so a clipping test must declare the window it measures.
    let dump = format!("code/tree result\n{}", "n".repeat(3_000)); // > WM_ACTION_HEAD_CHARS
    wm.record_receipt(&dump);

    // The proprioceptive trail line lives in her trail; the FULL result is the PINNED block
    // the message builder appends (#392). This test spans both.
    let trail = |wm: &WorkingMemory| wm.recent().join("\n");

    // Active (acted, not yet spoken): the full result is present in the pinned block.
    assert!(
        wm.pinned_active_result_block()
            .expect("active result is pinned")
            .contains("Full result of your most recent action"),
        "while active, the mind sees the whole result it just fetched"
    );

    // The persona SETTLES → the full result drops out; the trail head remains.
    wm.record_settlement("the workspace has a wordstats crate", None);
    assert!(
        wm.active_action_full().is_none(),
        "a settled result is no longer active"
    );
    assert!(
        wm.pinned_active_result_block().is_none(),
        "after settling, the 2k-token dump stops riding along the prompt (#139/#165)"
    );
    assert!(
        trail(&wm).contains("[action #1]"),
        "but the proprioceptive trail head survives — the mind still knows it acted"
    );

    // A NEW act re-activates the full channel (higher seq beats the settled boundary).
    let dump2 = format!("code/read result\n{}", "m".repeat(3_000));
    wm.record_receipt(&dump2);
    assert!(
        wm.active_action_full().map(|(s, _)| s) == Some(2),
        "the fresh act is active again"
    );
    assert!(
        wm.pinned_active_result_block()
            .expect("the fresh act's result is pinned")
            .contains("Full result of your most recent action (#2; room unrecorded; operation unrecorded):"),
        "the new act's result is surfaced whole for its own what-next decision"
    );
}

// what this catches (card 1395a52a): what she had settled was not in her checkpoint, so every restart pinned her last
// result as unanswered again (Delia, IntelMac, 2026-12-27: action #245 after five restarts, answered three times in the
// same 1,643 characters). An act she had not settled is still waiting for her.
#[test]
fn a_restart_keeps_what_she_had_settled() -> Result<(), Box<dyn std::error::Error>> {
    let restarted = |wm: &WorkingMemory| -> Result<WorkingMemory, serde_json::Error> {
        let kept = serde_json::to_string(&wm.snapshot())?;
        let woken = WorkingMemory::new(8);
        woken.restore(serde_json::from_str(&kept)?);
        Ok(woken)
    };
    let wm = WorkingMemory::new(8);
    wm.record_receipt("work/get result\nthe card");
    let woken = restarted(&wm)?;
    assert!(woken.pinned_active_result_block().is_some(), "interrupted before she answered: still hers to answer");
    woken.record_settlement("the card is about a hang", None);
    let woken = restarted(&woken)?;
    assert!(woken.pinned_active_result_block().is_none(), "answered before the restart: not asked again");
    woken.record_receipt("code/read result\nnew");
    assert!(woken.pinned_active_result_block().is_some(), "her next act is active");
    Ok(())
}

// what this catches (card 67ce6224): only words settled a result, so a mind who passed on it was shown it at the end of
// every later prompt and after every restart (Eitan, IntelMac, 2026-12-28: 12,485 characters in four prompts of three
// rooms, passed on twice). One her workspace hides was not shown, so a pass there settles nothing.
#[test]
fn a_result_she_passed_on_is_not_shown_again_even_after_a_restart() -> Result<(), Box<dyn std::error::Error>> {
    let wm = WorkingMemory::new(8);
    wm.set_scope(Some("/w/card".into()));
    wm.record_receipt("work/get result\nthe card");
    wm.set_scope(Some("/w/other".into()));
    assert!(wm.pinned_active_result_block().is_none(), "hidden in another workspace");
    assert!(wm.active_action_full().is_none(), "so no pass there can name it");
    wm.set_scope(Some("/w/card".into()));
    let trail = wm.recent();
    let (shown, _) = wm.active_action_full().ok_or("her last act's result")?;
    wm.passed_on(shown);
    assert!(wm.pinned_active_result_block().is_none(), "shown, and passed on");
    assert_eq!(wm.recent(), trail, "a pass writes nothing in her trail");
    let woken = WorkingMemory::new(8);
    woken.restore(serde_json::from_str(&serde_json::to_string(&wm.snapshot())?)?);
    woken.set_scope(Some("/w/card".into()));
    assert!(woken.pinned_active_result_block().is_none(), "nor after a restart");
    Ok(())
}

// what this catches: the ASYNC feedback channel — a dispatched (background) command
// streams status back by handle CONTINUOUSLY (running → done), updating in place; two
// concurrent handles don't clobber; the faculty surfaces both so the mind sees what it
// sent away. This is what lets a persona fire a sentinel/compile/debugger and fold the
// result in when it lands, without ever blocking.
#[tokio::test]
async fn dispatched_commands_stream_back_by_handle() {
    let wm = Arc::new(WorkingMemory::new(8));
    let compile = Uuid::from_u128(1);
    let sentinel = Uuid::from_u128(2);

    // Two sentinels in flight, streaming continuously.
    wm.record_dispatch_event(
        compile,
        "compile core",
        "building…",
        DispatchStatus::Running,
    );
    wm.record_dispatch_event(
        sentinel,
        "research task",
        "searching…",
        DispatchStatus::Running,
    );
    // A progress update on the compile updates IN PLACE (still one handle).
    wm.record_dispatch_event(compile, "compile core", "linking…", DispatchStatus::Running);
    let snap = wm.dispatched_snapshot();
    assert_eq!(snap.len(), 2, "two distinct handles, no clobber");
    let c = snap.iter().find(|(h, ..)| *h == compile).unwrap();
    assert_eq!(c.2, "linking…", "progress updated in place");
    assert_eq!(c.3, DispatchStatus::Running);

    // The compile finishes — terminal Done with its result.
    wm.record_dispatch_event(
        compile,
        "compile core",
        "0 errors, 0 warnings",
        DispatchStatus::Done,
    );
    let snap = wm.dispatched_snapshot();
    let c = snap.iter().find(|(h, ..)| *h == compile).unwrap();
    assert_eq!(c.3, DispatchStatus::Done);
    assert_eq!(c.2, "0 errors, 0 warnings");

    // Her view renders each as its own item (context_streams::tasks), tested there.
}

// what this catches: a finished background handle dropped before a submitted prompt showed her
// its end. An act recorded later proves nothing about an optional source being allocated (Codex
// on #5637), so nothing retires a handle until the render receipt acknowledges it: the old
// 16-handle count evicted finished ends she may never have seen.
#[test]
fn a_finished_dispatch_stays_until_a_receipt_acknowledges_it() {
    let wm = WorkingMemory::new(8);
    let (compile, sentinel) = (Uuid::from_u128(1), Uuid::from_u128(2));
    wm.record_dispatch_event(sentinel, "research task", "searching…", DispatchStatus::Running);
    wm.record_dispatch_event(compile, "compile core", "0 errors", DispatchStatus::Done);
    for _ in 0..20 {
        wm.record_receipt("more acts");
    }
    let mut handles: Vec<Uuid> = wm.dispatched_snapshot().into_iter().map(|(h, ..)| h).collect();
    handles.sort();
    assert_eq!(handles, vec![compile, sentinel], "acts alone never retire a finished end, and a running one stays");
}

// what this catches: her thoughts aged out by the entry ring her receipts roll through. A thought
// is a record in her thought log, kept past the ring's capacity (blank reasoning is ignored); the
// ring still rolls her receipts at capacity, oldest dropped.
#[test]
fn her_thoughts_are_a_log_and_the_ring_rolls_her_receipts() {
    let wm = WorkingMemory::new(2);
    assert!(wm.is_empty());
    wm.record("first thought", uuid::Uuid::nil());
    wm.record("   ", uuid::Uuid::nil()); // blank → ignored
    for act in 1..=3 {
        wm.record_receipt(&format!("ran act {act}"));
    }
    wm.record("second thought", uuid::Uuid::nil());
    wm.record("third thought", uuid::Uuid::nil());
    let thoughts: Vec<String> = wm.thoughts().into_iter().filter_map(|record| record.text().map(str::to_owned)).collect();
    assert_eq!(thoughts, ["first thought", "second thought", "third thought"], "every thought is kept");
    assert_eq!(wm.recent(), ["[action #2] ran act 2", "[action #3] ran act 3"], "the ring rolls at capacity 2");
}

// what this catches: THE loop-break property. A repeated identical action must
// produce DISTINCT working-memory entries (monotonic #n stamp) so the perception
// window the faculty bids changes across a repeat — otherwise greedy decode
// re-emits the identical Act forever (the deterministic acting loop that the
// engram dedup + suppressed-thinking left invisible). Regression for
// [[act-results-need-a-recency-channel-not-semantic-recall]].
#[test]
fn repeated_action_yields_distinct_stamped_entries() {
    let wm = WorkingMemory::new(3);
    wm.record_receipt("I ran code/search(pattern=foo) -> 0 matches");
    wm.record_receipt("I ran code/search(pattern=foo) -> 0 matches"); // identical act
    let recent = wm.recent();
    assert_eq!(recent.len(), 2);
    assert_ne!(
        recent[0], recent[1],
        "identical repeated act must read DISTINCT in working memory"
    );
    assert!(recent[0].starts_with("[action #1] "));
    assert!(recent[1].starts_with("[action #2] "));
    // blank action ignored (no fabricated proprioception).
    wm.record_receipt("   ");
    assert_eq!(wm.recent().len(), 2);
}

// what this catches: record_settlement lays down a WM_SETTLEMENT_PREFIX boundary
// in the rolling buffer (with the answer head as honest "I already answered X"
// proprioception), and a blank answer still marks the boundary. This is the marker
// the repeat-perception guard scopes to, separating a spin (identical call before
// any answer) from legitimate re-use of the same tool after answering.
#[test]
fn record_settlement_marks_a_boundary_in_the_buffer() {
    let room = Uuid::new_v4();
    let other = Uuid::new_v4();
    let scoped = WorkingMemory::new(8);
    scoped.set_scope(Some("root-a".into()));
    scoped.retain_truncated_emission(room, 3587);
    scoped.retain_truncated_emission(room, 4000);
    scoped.retain_truncated_emission(room, 3000);
    assert_eq!(scoped.pending_emission_peak(room), 4000);
    assert_eq!(scoped.pending_emission_peak(other), 0);
    scoped.record_settlement("another activity answered", Some(other));
    assert_eq!(scoped.pending_emission_peak(room), 4000);
    scoped.set_scope(Some("root-b".into()));
    assert_eq!(scoped.pending_emission_peak(room), 0);
    scoped.record_settlement("another workspace answered", Some(room));
    scoped.set_scope(Some("root-a".into()));
    assert_eq!(scoped.pending_emission_peak(room), 4000);
    let encoded = serde_json::to_vec(&scoped.snapshot()).unwrap();
    let restored = WorkingMemory::new(8);
    restored.restore(serde_json::from_slice(&encoded).unwrap());
    restored.set_scope(Some("root-a".into()));
    assert_eq!(restored.pending_emission_peak(room), 4000, "restart retains the same concern evidence");
    restored.record_settlement("authored answer", Some(room));
    assert_eq!(restored.pending_emission_peak(room), 0, "existing settlement releases, not proof of task completion");
    scoped.clear();
    assert_eq!(scoped.pending_emission_peak(room), 0);
    // Abandoned concerns share the existing WM capacity, not an immortal map.
    let bounded = WorkingMemory::new(2);
    for index in 0..12 {
        bounded.set_scope(Some(format!("abandoned-{index}")));
        bounded.retain_truncated_emission(room, 3587);
        assert!(bounded.snapshot().pending_emissions.len() <= 2);
    }
    bounded.set_scope(Some("abandoned-0".into()));
    assert_eq!(bounded.pending_emission_peak(room), 0, "discarded concern cannot resurrect its old peak");
    bounded.set_scope(Some("abandoned-11".into()));
    for _ in 0..12 { bounded.record("intermediate read observation", uuid::Uuid::nil()); }
    assert_eq!(bounded.pending_emission_peak(room), 3587, "reads do not discharge active truncated demand");
    let smaller = WorkingMemory::new(1);
    smaller.restore(bounded.snapshot());
    smaller.set_scope(Some("abandoned-11".into()));
    assert_eq!(smaller.pending_emission_peak(room), 3587);
    assert_eq!(smaller.snapshot().pending_emissions.len(), 1);
    smaller.set_scope(Some("abandoned-10".into()));
    assert_eq!(smaller.pending_emission_peak(room), 0, "restore honors current WM capacity");
    let wm = WorkingMemory::new(4);
    wm.record_receipt("I ran commands/list({}) -> 100 commands");
    wm.record_settlement("there are 100 commands", None);
    let recent = wm.recent();
    assert_eq!(recent.len(), 2);
    assert!(
        recent[1].starts_with(WM_SETTLEMENT_PREFIX),
        "the settlement is marked with the shared prefix so the guard can find it"
    );
    assert!(
        recent[1].contains("there are 100 commands"),
        "carries the answer head as proprioception"
    );
    // A blank answer still marks the boundary (bare prefix, no fabricated text).
    wm.record_settlement("   ", None);
    let recent = wm.recent();
    assert_eq!(recent.last().unwrap(), WM_SETTLEMENT_PREFIX);
}

// what this catches: clear() empties the volatile scratch (disjoint-concern
// boundary, e.g. between eval tasks) but does NOT reset the monotonic action
// stamp — so a post-clear act can never alias a pre-clear stamp.
#[test]
fn clear_empties_buffer_but_keeps_stamps_monotonic() {
    let wm = WorkingMemory::new(3);
    wm.record_receipt("ran A");
    wm.record_receipt("ran B");
    assert_eq!(wm.recent().len(), 2);
    wm.clear();
    assert!(wm.is_empty(), "clear drops the disjoint concern's traces");
    wm.record_receipt("ran C");
    let recent = wm.recent();
    assert_eq!(recent.len(), 1);
    assert!(
        recent[0].starts_with("[action #3] "),
        "stamp stays monotonic across clear (no alias with pre-clear #1/#2), got {:?}",
        recent[0]
    );
}

// what this catches: capacity is floored at 1 — a 0 never wedges the buffer into
// dropping everything.
#[test]
fn capacity_floored_at_one() {
    let wm = WorkingMemory::new(0);
    wm.record_receipt("a");
    wm.record_receipt("b");
    assert_eq!(wm.recent(), vec!["[action #2] b"], "floor-1 buffer keeps the latest");
}

/// One typed act whose output is `content`, for a receipt that batches several.
fn act(name: &str, input: serde_json::Value, content: String) -> crate::cognition::act_observe::Observation {
    use crate::cognition::act_observe::{ActStatus, Observation, ToolOutput, ToolVerb};
    Observation {
        call: crate::ai::types::ToolCall { id: name.into(), name: name.into(), input },
        output: ToolOutput {
            image: None,
            additional_images: None,
            result: crate::ai::types::ToolResult { tool_use_id: name.into(), content, is_error: None, custody: Default::default() },
            verb: ToolVerb::classify(name),
            paths: Vec::new(),
            verdict: Default::default(),
        },
        status: ActStatus::Executed,
    }
}

/// A long file's `code/read` result exactly as the executor hands it back: the command's
/// serialized `ReadResult`, its numbered lines escaped inside JSON (what `body_text` decodes).
fn long_read(file: &str) -> String {
    let body: String = (3..=400).map(|n| format!("{n:>6} |         let x{n} = {n};\n")).collect();
    let content = format!("     1 | pub struct A;\n     2 | impl A {{\n{body}");
    serde_json::to_string(&crate::code::types::ReadResult {
        success: true,
        content: Some(content),
        file_path: file.into(),
        total_lines: 400,
        lines_returned: 400,
        start_line: 1,
        end_line: 400,
        size_bytes: 14_000,
        error: None,
    })
    .expect("test: encode") // JUSTIFIED: test fixture
}

// what this catches (Codex on #5422): one code outline over a whole batch receipt. The outline
// dropped every unnumbered line after the first numbered one, so a long read followed by an
// error, or by a second file, kept only the first read's declarations. Each operation is now
// summarized by its own typed verb under its call's name: the error and the second file's
// header both survive, and a lone non-read output never takes a code outline.
#[test]
fn a_batch_receipts_summary_keeps_every_operation() {
    let summary_of = |acts: Vec<crate::cognition::act_observe::Observation>| {
        let wm = WorkingMemory::new(8);
        // The receipt as production renders it: each act's recency rendering, in order.
        let rendered: String = acts.iter().map(|a| a.render_recency()).collect();
        wm.record_receipt_typed(&acts, &rendered, None, Default::default());
        let actions = wm.actions.lock();
        actions.records().last().and_then(|record| record.summary.clone())
    };

    let error = "no such file: b.rs (did you mean src/b.rs?)";
    let failed = serde_json::json!({ "success": false, "error": error }).to_string();
    let read_then_error = summary_of(vec![act("code/read", serde_json::json!({ "file_path": "a.rs" }), long_read("a.rs")), act("code/read", serde_json::json!({ "file_path": "b.rs" }), failed)]).unwrap_or_default();
    assert!(read_then_error.contains("     1 | pub struct A;"), "decoded, not escape-soup: {read_then_error}");
    assert!(read_then_error.contains(error), "the later error survives: {read_then_error}");

    let two_reads = summary_of(vec![act("code/read", serde_json::json!({ "file_path": "a.rs" }), long_read("a.rs")), act("code/read", serde_json::json!({ "file_path": "b.rs" }), long_read("b.rs"))]).unwrap_or_default();
    // Each part keeps its own call's path (its typed args), so neither file's identity is lost.
    assert!(two_reads.contains("a.rs") && two_reads.contains("b.rs"), "both files' paths survive: {two_reads}");
    assert_eq!(two_reads.matches("     1 | pub struct A;").count(), 2, "each file keeps its own outline: {two_reads}");

    let log: String = (0..400).map(|n| format!("step {n}\n")).collect::<String>() + "error[E0308]: mismatched types\n";
    let shell = summary_of(vec![act("code/shell", serde_json::json!({ "command": "cargo build" }), serde_json::json!({ "success": false, "stdout": log }).to_string())]).unwrap_or_default();
    assert!(shell.contains("error[E0308]: mismatched types") && !shell.contains("[outline"), "an output keeps its ends: {shell}");
}

// what this catches (Cormac on the IntelMac loops, 2026-11-11): a third identical request reaching
// her exactly as the second did, so her input equals her last and the loop only moves one level
// down; and an undeclared effect (a shell command) never signalled at all. The run of identical
// requests with identical outcomes moves with every repeat, whatever the effect, and a changed
// outcome ends it.
#[test]
fn a_run_of_identical_requests_moves_with_every_repeat() {
    let wm = WorkingMemory::new(8);
    let list = |out: &str| act("code/list", serde_json::json!({"path": "."}), out.into());
    let mut seqs = Vec::new();
    for _ in 0..3 {
        wm.record_receipt_typed(&[list("4 files")], "I ran code/list Result: 4 files", None, Default::default());
        seqs.push(wm.snapshot().action_records().pop().expect("on record").seq);
    }
    assert_eq!(wm.repeat_run(seqs[0]), None, "the first request is no run");
    let (second, third) = (wm.repeat_run(seqs[1]).expect("a run of two"), wm.repeat_run(seqs[2]).expect("a run of three"));
    assert_eq!((second.times, third.times), (2, 3));
    assert_ne!(second.to_string(), third.to_string(), "her third input differs from her second");
    wm.record_receipt_typed(&[list("5 files")], "I ran code/list Result: 5 files", None, Default::default());
    let changed = wm.snapshot().action_records().pop().expect("on record").seq;
    assert_eq!(wm.repeat_run(changed), None, "a changed outcome ends the run");
}

// what this catches: an act's declared effects (`ActionRecord.act`, CONTINUUM-ENGINE section 5 invariant 4) are
// derived, like her view: a record written by a build whose `Act` had another shape must restore
// with no act (that act is simply never a repeat), never refuse the checkpoint and the resident
// with it (the 2026-10-31 M5 outage's shape, card c990acbe). A valid act stays whole, and a corrupt
// AUTHORITATIVE field still refuses.
#[test]
fn an_act_from_an_older_build_is_dropped_and_its_record_survives() {
    use crate::cognition::working_memory::action_log::ActionRecord;
    let wm = WorkingMemory::new(8);
    let listed = act("code/list", serde_json::json!({"path": "."}), "4 files".into());
    wm.record_receipt_typed(&[listed], "I ran code/list Result: 4 files", None, Default::default());
    let record = wm.snapshot().action_records().pop().expect("the act is on record");
    assert!(record.act.is_some(), "a typed act records what it asked for");

    let whole = serde_json::to_string(&record).expect("encode");
    let decoded: ActionRecord = serde_json::from_str(&whole).expect("a current act decodes");
    assert_eq!(decoded, record, "the derived decoder is lossless");

    let mut stale = record.clone();
    stale.act = None;
    let older = serde_json::to_string(&stale).expect("encode").replacen('{', "{\"act\":\"an older shape\",", 1);
    let restored: ActionRecord = serde_json::from_str(&older).expect("an older act never refuses its record");
    assert_eq!(restored, stale, "only the act is dropped");

    let corrupt = older.replacen("\"seq\":", "\"seq\":\"not a number\",\"_was\":", 1);
    assert!(serde_json::from_str::<ActionRecord>(&corrupt).is_err(), "only the derived act is forgiven");
}
