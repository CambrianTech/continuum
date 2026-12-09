//! Open views: paging cursors over a large file that survive the history fit.
#![cfg(test)]

use super::*;
use crate::ai::types::{ResultCustody, ToolCall, ToolResult};
use crate::cognition::act_observe::{ActStatus, Observation, ToolOutput, ToolVerb};

const PATH: &str = "core/source-hygiene/src/lib.rs";

/// A `code/read` of `start..=end` of a `total`-line file, as the executor renders it
/// (`result_store::result_text` over the command's `ReadResult`). `stored_head` = how many
/// lines of that text she was shown when it was saved whole as `handle`.
fn read(start: u32, end: u32, total: u32, stored_head: Option<(usize, &str)>) -> Observation {
    let body = (start..=end)
        .map(|n| format!("{n:>6} | line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let value = serde_json::to_value(crate::code::types::ReadResult {
        success: true,
        content: Some(body),
        file_path: PATH.into(),
        total_lines: total,
        lines_returned: end - start + 1,
        start_line: start,
        end_line: end,
        size_bytes: 22_000,
        error: None,
    })
    .expect("test: encode");
    let full = crate::cognition::result_store::result_text(&value);
    let (content, custody) = match stored_head {
        None => (
            full,
            ResultCustody::Whole {
                handle: "small".into(),
            },
        ),
        Some((lines, handle)) => {
            let head: Vec<&str> = full.lines().take(lines).collect();
            (
                format!("[this result is saved whole as output `{handle}`]\n{}\n[the rest is not shown]", head.join("\n")),
                ResultCustody::Pointer { handle: handle.into() },
            )
        }
    };
    Observation {
        call: ToolCall {
            id: format!("read-{start}"),
            name: "code/read".into(),
            input: serde_json::json!({ "file_path": PATH, "start_line": start, "end_line": end }),
        },
        output: ToolOutput {
            image: None,
            additional_images: None,
            result: ToolResult {
                tool_use_id: format!("read-{start}"),
                content,
                is_error: None,
                custody,
            },
            verb: ToolVerb::classify("code/read"),
            paths: Vec::new(),
            verdict: Default::default(),
        },
        status: ActStatus::Executed,
    }
}

fn record(wm: &WorkingMemory, act: Observation) {
    wm.record_receipt_typed(
        &[act],
        "[action] code/read",
        None,
        saved("open-view-receipt"),
    );
}

// Intent is retained as detail, but cannot truthfully be described as understanding of
// a result that had not arrived when the intent was written.
#[test]
fn a_view_keeps_pre_read_intent_without_claiming_it_is_understanding() {
    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 498, 498, None));
    wm.annotate_open_views(
        "each rule is a module with a predicate over SourceFile, registered in scan()",
    );
    let block = wm.open_views_block().expect("an open view renders");
    assert!(block.contains("intent before this read: \"each rule is a module with a predicate over SourceFile, registered in scan()\""), "{block}");
    record(&wm, read(1, 80, 498, None));
    wm.annotate_open_views("the Violation struct is the report shape");
    let block = wm.open_views_block().expect("still open");
    assert!(
        block.contains("the Violation struct is the report shape")
            && !block.contains("registered in scan()"),
        "the newest read's note replaces the older: {block}"
    );
}

// what this catches: a read's range living only in conversation history, which the
// fit drops first (Benchy, the M5, 2026-10-17: re-read lib.rs from line 1 every turn
// at 66k tokens asked against a 34,560 window). The receipt itself must open a view
// with the exact range the read showed and the file's size, and the rendered block
// must say what is still unread.
#[test]
fn a_code_read_opens_a_view_with_the_range_it_showed() {
    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 250, 498, None));
    let views = wm.snapshot().open_views;
    assert_eq!(views.len(), 1, "{views:?}");
    assert_eq!(
        views[0].subject,
        crate::cognition::open_views::ViewSubject::File { path: PATH.into() }
    );
    assert_eq!(
        (
            views[0].total_lines,
            views[0].seen.clone(),
            views[0].handle.clone()
        ),
        (Some(498), vec![(1, 250)], None)
    );
    let block = wm.open_views_block().expect("an open view renders");
    assert!(
        block.contains(&format!(
            "- {PATH}, 498 lines: read 1-250; not yet read 251-498"
        )),
        "{block}"
    );
}

// what this catches (the M5, 2026-11-10: 20 identical re-reads, Atlas read one 666-line file 4
// times): a whole file read inline left only "(all of it)" once it folded out of her view, with
// nothing to reopen, and `./x` and `x` were two views. A whole inline read names its handle; one
// spelling is one view.
#[test]
fn a_whole_file_read_inline_names_its_handle_and_one_spelling_is_one_view() {
    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 498, 498, None));
    let views = wm.snapshot().open_views;
    assert_eq!(
        views[0].handle.as_deref(),
        Some("small"),
        "the whole read is reopenable by its handle"
    );
    let block = wm.open_views_block().expect("renders");
    assert!(
        block.contains("read 1-498 (all of it) (that whole read is saved as output `small`)"),
        "{block}"
    );
    let mut again = read(1, 10, 498, None);
    again.call.input =
        serde_json::json!({ "file_path": format!("./{PATH}"), "start_line": 1, "end_line": 10 });
    record(&wm, again);
    assert_eq!(wm.snapshot().open_views.len(), 1, "./{PATH} is {PATH}");
}

// what this catches: a second, overlapping page of the same file opening a second
// view or listing both ranges side by side, so the cursor grows with every page
// instead of saying how far she has got. Overlapping and touching ranges merge; the
// stored read's cursor comes from the lines she was SHOWN (its head), not from the
// range she asked for, and it names the handle the rest is saved under.
#[test]
fn overlapping_reads_merge_and_a_stored_read_counts_only_its_shown_head() {
    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 250, 498, None));
    record(&wm, read(200, 300, 498, None));
    assert_eq!(
        wm.snapshot().open_views[0].seen,
        vec![(1, 300)],
        "1-250 and 200-300 are one range"
    );
    // Asked for 301-498, saved whole, shown the pointer, the header and 120 numbered lines.
    record(&wm, read(301, 498, 498, Some((121, "abc123"))));
    let views = wm.snapshot().open_views;
    assert_eq!(views.len(), 1, "one file is one view: {views:?}");
    assert_eq!(views[0].seen, vec![(1, 420)], "only 301-420 were shown");
    assert_eq!(views[0].handle.as_deref(), Some("abc123"));
    let block = wm.open_views_block().expect("renders");
    assert!(
        block.contains(
            "read 1-420; not yet read 421-498 (that whole read is saved as output `abc123`)"
        ),
        "{block}"
    );
    record(&wm, read(421, 498, 498, None));
    let block = wm.open_views_block().expect("renders");
    assert!(
        block.contains(&format!("- {PATH}, 498 lines: read 1-498 (all of it)")),
        "{block}"
    );
}

// what this catches: the cursor dying with the process. A restart that forgets what
// she has read sends her back to line 1 exactly as the dropped history did; the view
// must ride the checkpoint's own encoding, render byte-identically after restore
// (a stable block keeps the KV prefix), and keep the handle it names resolvable.
#[test]
fn an_open_view_survives_checkpoint_and_restore() {
    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 120, 498, Some((121, "feedface00000001"))));
    let before = wm.open_views_block().expect("renders");
    let snapshot = wm.snapshot();
    assert!(
        snapshot.reachable_handles().contains("feedface00000001"),
        "the checkpoint keeps the view's saved read reachable"
    );
    let written = serde_json::to_string(&snapshot).expect("test: encode");
    let read_back: VolatileSnapshot = serde_json::from_str(&written).expect("test: decode");
    let restored = WorkingMemory::new(3);
    restored.restore(read_back);
    assert_eq!(
        restored.open_views_block().as_deref(),
        Some(before.as_str())
    );
    assert!(
        before.contains(PATH)
            && before.contains("498 lines")
            && before.contains("read 1-120")
            && before.contains("`feedface00000001`"),
        "{before}"
    );
    // A checkpoint written before this field has no views and loads.
    let legacy = written.replace(
        &format!(
            ",\"open_views\":{}",
            serde_json::to_string(&snapshot.open_views).expect("test: encode")
        ),
        "",
    );
    assert!(!legacy.contains("open_views"), "the field was stripped");
    let legacy: VolatileSnapshot =
        serde_json::from_str(&legacy).expect("a pre-field checkpoint decodes");
    assert!(legacy.open_views.is_empty());
}

// what this catches (Codex on #5376): her view keeping a view her hands cannot see. When her
// hands move to another checkout, a view opened in the first is retired from her context view
// (keyed by its checkout, so the same relative path in two checkouts is two views), and it is
// offered again when her hands return.
#[test]
fn a_view_in_a_checkout_her_hands_left_is_retired_from_her_view() {
    use continuum_context::source::Source;
    use continuum_context::view::{Claim, View};

    let wm = WorkingMemory::new(3);
    wm.set_scope(Some("/checkouts/a".into()));
    record(&wm, read(1, 40, 498, None));
    let views = crate::cognition::context_streams::open_views::OpenViews {
        memory: &wm,
        persona: uuid::Uuid::nil(),
    };
    let whole = |claims: &[Claim]| claims.iter().map(|claim| claim.full).collect();
    let (mut view, _) = match View::start(
        &continuum_context::cost::Chars,
        Vec::new(),
        &[&views as &dyn Source<_>],
        whole,
    ) {
        Ok(started) => started,
        Err(mismatch) => panic!("test: {mismatch}"),
    };
    let text = |view: &View<crate::cognition::context_streams::ContextMessage>| {
        view.render()
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(
        text(&view).contains(PATH),
        "the view she opened in checkout a"
    );

    wm.set_scope(Some("/checkouts/b".into()));
    assert!(
        wm.open_view_lines().is_empty(),
        "not visible from checkout b"
    );
    view.advance(&[&views as &dyn Source<_>]);
    assert!(
        text(&view).contains("[not visible from here] /checkouts/a/file/"),
        "{}",
        text(&view)
    );
    assert_eq!(
        view.advance(&[&views as &dyn Source<_>]).chars,
        0,
        "retired once"
    );

    wm.set_scope(Some("/checkouts/a".into()));
    let back = view.advance(&[&views as &dyn Source<_>]);
    assert_eq!(back.items, 1, "offered again when her hands return");
}

// Capture57: eight cursor records carried 25,534 characters of copied pre-read intent
// as mandatory pointers. A larger note must increase demand, never the cursor floor.
// Exercise the actual source and epoch turnover; no per-source truncation or cap.
#[test]
fn planning_detail_yields_to_cursor_and_returns_when_granted() {
    use continuum_context::source::Source;
    use continuum_context::view::{claims, Claim, View};

    let wm = WorkingMemory::new(3);
    record(&wm, read(1, 498, 498, None));
    let source = crate::cognition::context_streams::open_views::OpenViews {
        memory: &wm,
        persona: uuid::Uuid::nil(),
    };
    let sources: &[&dyn Source<_>] = &[&source];
    let cursor_floor = claims(&continuum_context::cost::Chars, sources)[0].floor;
    let intent = "I need to inspect the implementation before deciding what to change. ".repeat(64);
    wm.annotate_open_views(&intent);
    let demand = claims(&continuum_context::cost::Chars, sources);
    assert_eq!(
        demand[0].floor, cursor_floor,
        "intent is not mandatory input"
    );
    assert!(demand[0].full > cursor_floor + intent.len());
    let whole = |claims: &[Claim]| claims.iter().map(|c| c.full).collect();
    let floor = |claims: &[Claim]| claims.iter().map(|c| c.floor).collect();
    let (mut view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), sources, whole)
        .expect("matching grants");
    let text = |view: &View<crate::cognition::context_streams::ContextMessage>| {
        view.render()
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert!(text(&view).contains(intent.trim()));
    view.turn_over(&continuum_context::cost::Chars, Vec::new(), sources, floor)
        .expect("matching grants");
    let reduced = text(&view);
    assert!(
        reduced.contains(PATH) && reduced.contains("read 1-498 (all of it)"),
        "{reduced}"
    );
    assert!(
        reduced.contains("code_read") && reduced.contains("start_line/end_line"),
        "retrieval remains resolvable: {reduced}"
    );
    assert!(
        !reduced.contains("I need to inspect"),
        "pre-read planning must yield: {reduced}"
    );
    assert_eq!(
        claims(&continuum_context::cost::Chars, sources),
        demand,
        "allocation does not rewrite stored wants"
    );

    // Checkpointing preserves the complete note even while its visible level is a cursor.
    let restored = WorkingMemory::new(3);
    restored.restore(wm.snapshot());
    let restored_source = crate::cognition::context_streams::open_views::OpenViews {
        memory: &restored,
        persona: uuid::Uuid::nil(),
    };
    view.turn_over(
        &continuum_context::cost::Chars,
        Vec::new(),
        &[&restored_source],
        whole,
    )
    .expect("matching grants");
    assert!(
        text(&view).contains(intent.trim()),
        "the allocation never deleted the note"
    );
}

/// Her whole read of the file, then an applied edit of it: the edit she has in hand (for the
/// history tests, which bound what leaves RAM by it).
pub(super) fn record_read_and_edit(wm: &WorkingMemory) {
    record(wm, read(1, 498, 498, None));
    wm.record_receipt_typed(
        &[edit(PATH)],
        "[action] code/edit ok: 1 replacement",
        None,
        saved("the-edit"),
    );
}

/// A `code/edit` of `path` that applied, as the executor reports it.
fn edit(path: &str) -> Observation {
    Observation {
        call: ToolCall {
            id: "edit".into(),
            name: "code/edit".into(),
            input: serde_json::json!({ "file_path": path, "old_string": "ConcurrentClaim", "new_string": "ActuateSkipReason::ConcurrentClaim" }),
        },
        output: ToolOutput {
            image: None,
            additional_images: None,
            result: ToolResult {
                tool_use_id: "edit".into(),
                content: "ok: 1 replacement".into(),
                is_error: None,
                custody: ResultCustody::Whole {
                    handle: "edit".into(),
                },
            },
            verb: ToolVerb::classify("code/edit"),
            paths: Vec::new(),
            verdict: Default::default(),
        },
        status: ActStatus::Executed,
    }
}

/// A `code/git/commit` that landed, as the executor reports it: the act that closes her change.
fn commit() -> Observation {
    Observation {
        call: ToolCall {
            id: "commit".into(),
            name: "code/git/commit".into(),
            input: serde_json::json!({ "message": "the change" }),
        },
        output: ToolOutput {
            image: None,
            additional_images: None,
            result: ToolResult {
                tool_use_id: "commit".into(),
                content: "ok: committed".into(),
                is_error: None,
                custody: ResultCustody::Whole {
                    handle: "commit".into(),
                },
            },
            verb: ToolVerb::classify("code/git/commit"),
            paths: Vec::new(),
            verdict: Default::default(),
        },
        status: ActStatus::Executed,
    }
}

/// Her whole read of the 498-line file, then `newer` acts of other output after it, each `size`
/// chars; with `edits`, an edit of the file she read (by its absolute path in her checkout, when
/// she stands in one, as Aris's edits named it) and her note on what it did, between her plan and
/// the newer acts. Returns her note.
fn working(wm: &WorkingMemory, edits: bool, newer: usize, size: usize) -> &'static str {
    let edited = wm
        .scope
        .lock()
        .as_deref()
        .map_or_else(|| PATH.to_owned(), |checkout| format!("{checkout}/{PATH}")); // map_or_else: no checkout, the path as read
    let body = (1..=498)
        .map(|n| format!("{n:>6} | line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    wm.record_receipt_typed(
        &[read(1, 498, 498, None)],
        &format!("[action] code/read {PATH}\n{body}"),
        None,
        saved("the-file"),
    );
    wm.record(&format!(
        "items 1-4 from the review; I will do 4 first. {}",
        "weighing where ConcurrentClaim is decided. ".repeat(20)
    ));
    let note = "my edit applied: item 4 is done; next items 1-3";
    // Each later thought a millisecond after the result it follows, so which one follows a result
    // is exact whatever the test's pace (live, a thought follows a generation, seconds after it).
    let think = |text: &str| {
        let returned = wm
            .actions
            .lock()
            .records()
            .last()
            .and_then(|record| record.received_ms)
            .unwrap_or(0); // unwrap_or: every record here carries its time
        let occurrence = wm.next_entry_seq.fetch_add(1, Ordering::Relaxed);
        wm.thoughts.lock().push(ThoughtRecord::new(
            occurrence,
            text.to_owned(),
            returned + 1,
        ));
    };
    if edits {
        wm.record_receipt_typed(
            &[edit(&edited)],
            "[action] code/edit ok: 1 replacement",
            None,
            saved("the-edit"),
        );
        think(note);
    }
    for n in 0..newer {
        wm.record_receipt_typed(
            &[],
            &format!(
                "[action] code/shell cargo check {n}\n{}",
                "warning: unused import\n".repeat(size / 23)
            ),
            None,
            saved(&format!("shell-{n}")),
        );
        think(&format!(
            "cargo check {n}: {}",
            "the build is still running, polling it again. ".repeat(10)
        ));
    }
    note
}

// what this catches: what her work in hand is, read off typed state. A read made for the change she
// is making is in hand before any edit (Atlas on the M5, 2026-11-16, card 29f5cd07: reads made to
// prepare an edit collapsed each other and he re-read one file nine acts running), and her commit
// closes the change; an applied edit of that file (her read by its checkout-relative path, her edit by its absolute
// path in the checkout, as Aris's on the M5) puts its newest read and her first thought after the
// edit's result in hand; the thought she had before the edit is not her note on it; and the edit
// survives her checkpoint.
#[test]
fn an_edit_of_a_file_she_has_open_puts_its_read_and_her_note_on_it_in_hand() {
    let checkout = || Some("/work/29f11bbd".to_owned());
    let wm = WorkingMemory::new(8);
    wm.set_scope(checkout());
    working(&wm, false, 0, 0);
    let her_read = wm
        .actions
        .lock()
        .records()
        .next()
        .map(|record| record.seq)
        .expect("test: her read is recorded"); // test: recorded above
    assert_eq!(
        wm.in_hand().reads,
        std::collections::HashSet::from([ActSeq(her_read)]),
        "a read made for her change is in hand before any edit"
    );
    wm.record_receipt_typed(
        &[commit()],
        "[action] code/git/commit ok",
        None,
        saved("the-commit"),
    );
    assert_eq!(
        wm.in_hand(),
        crate::cognition::working_memory::in_hand::InHand::default(),
        "her commit closes the change: its reads leave her hand"
    );

    let wm = WorkingMemory::new(8);
    wm.set_scope(checkout());
    let note = working(&wm, true, 0, 0);
    let in_hand = wm.in_hand();
    let (acts, _) = wm.action_renderings();
    assert_eq!(
        in_hand.reads,
        std::collections::HashSet::from([ActSeq(acts[0].seq)]),
        "the read of the file she is editing"
    );
    let thoughts = wm.thoughts();
    let noted = thoughts
        .iter()
        .find(|thought| thought.text() == Some(note))
        .map(|thought| ThoughtOccurrence(thought.occurrence));
    assert_eq!(
        in_hand.notes,
        noted
            .into_iter()
            .collect::<std::collections::HashSet<ThoughtOccurrence>>(),
        "her note on what the edit did, never the plan she had before it"
    );

    let restored = WorkingMemory::new(8);
    restored.restore(wm.snapshot());
    restored.set_scope(checkout());
    assert_eq!(
        restored.in_hand(),
        in_hand,
        "her edit in hand survives a restart"
    );

    // Aris after 00:28Z: a whole read, then reads of single regions. The whole read stays the one
    // her view keeps; a region never replaces it.
    record(&wm, read(400, 450, 498, None));
    assert_eq!(
        wm.in_hand().reads,
        in_hand.reads,
        "a later partial read does not replace her whole read"
    );
}

// what this catches: Aris on the M5, 2026-11-14 00:24-00:28Z. Two overflow turnovers collapsed the
// file she was editing to its outline and her "item 4 is done" note with it, and she read the file
// whole again after each. Replayed in shape: her whole read, her plan, the edit and her note, then
// newer acts and thoughts. A turnover under a grant that holds each source's newest end (her newest
// act and thought, and her work in hand) keeps the file and her note whole while the newer acts
// collapse oldest first; without the edit the same start collapses the file.
#[test]
fn a_turnover_with_an_open_edit_keeps_the_file_and_her_note_on_it_whole() {
    use crate::cognition::context_streams::{actions::Actions, thoughts::Thoughts, ContextMessage};
    use continuum_context::source::Source;
    use continuum_context::view::{Claim, View};

    let tight = |claims: &[Claim]| {
        claims
            .iter()
            .map(|claim| claim.floor + claim.newest)
            .collect()
    };
    let text = |view: &View<ContextMessage>| {
        view.render()
            .map(|m| m.text.clone())
            .collect::<Vec<_>>()
            .join("\n")
    };
    let start = |wm: &WorkingMemory| {
        let actions = Actions {
            memory: wm,
            persona: uuid::Uuid::nil(),
        };
        let thoughts = Thoughts {
            memory: wm,
            persona: uuid::Uuid::nil(),
        };
        let sources: &[&dyn Source<ContextMessage>] = &[&actions, &thoughts];
        let (view, _) = View::start(&continuum_context::cost::Chars, Vec::new(), sources, tight)
            .expect("matching grants"); // expect: one grant per claim cannot mismatch
        text(&view)
    };
    let file = "   498 | line 498";

    let wm = WorkingMemory::new(8);
    let note = working(&wm, true, 6, 2_000);
    let shown = start(&wm);
    assert!(
        shown.contains(file) && shown.contains("     1 | line 1\n"),
        "the file she is editing is whole"
    );
    assert!(
        shown.contains(note),
        "her note on what her edit did is whole"
    );
    assert!(
        !shown.contains("cargo check 1\n"),
        "a newer act than the file collapses: the rest keeps oldest-first"
    );

    // Atlas's case: the file read for the change, no edit yet, newer acts after it: still whole
    let wm = WorkingMemory::new(8);
    working(&wm, false, 6, 2_000);
    assert!(
        start(&wm).contains(file),
        "a file read for the change she is making stays whole before her edit"
    );

    // once her commit closes the change, the same start collapses it like any older act
    wm.record_receipt_typed(
        &[commit()],
        "[action] code/git/commit ok",
        None,
        saved("the-commit"),
    );
    assert!(
        !start(&wm).contains(file),
        "after her commit the file is an older act and collapses"
    );
}
