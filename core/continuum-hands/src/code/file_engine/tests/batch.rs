#![cfg(test)]
use super::*;

// what this catches: line numbers in a batch referring to the file she READ, while each edit applied
// against the result of the one before — the defect card d3aa8219 names (Atlas's batch edits shifted
// under sequential application and corrupted the file). Every leaf now resolves against the ORIGINAL
// into a byte range, so each means what it meant when she wrote it whatever order the batch lists them.
#[test]
fn a_batch_lands_where_the_file_she_read_says_whatever_order_it_lists_them() {
    // 45 lines, each naming its own number, so a shifted landing is visible in the text itself.
    let content: String = (1..=45).map(|n| format!("line {n} of forty-five\n")).collect();
    let replace_three = EditMode::LineRange {
        start_line: 10,
        end_line: 12,
        new_content: "TEN\nELEVEN\n".to_string(),
    };
    let insert_far = EditMode::InsertAt {
        line: 40,
        content: "inserted before forty\n".to_string(),
    };
    for batch in [
        vec![replace_three.clone(), insert_far.clone()], // written order
        vec![insert_far.clone(), replace_three.clone()], // reversed: the old sequential code shifted this one
    ] {
        let edits = EditMode::Batch { edits: batch };
        let out = apply_edit(&content, &edits).expect("the batch must land");
        assert!(
            out.contains("TEN\nELEVEN\nline 13 of forty-five\n"),
            "the three-line replacement sits where line 10 was:\n{out}"
        );
        assert!(
            out.contains("inserted before forty\nline 40 of forty-five\n"),
            "the insert sits before what was line 40, regardless of order:\n{out}"
        );
        assert!(
            out.contains("line 9 of forty-five\n") && out.contains("line 45 of forty-five\n"),
            "everything around the edits is byte-identical:\n{out}"
        );
    }
}

// what this catches: two edits covering the same bytes — a SearchReplace whose anchor sits inside a
// LineRange another edit replaces. The old code applied them in some order and one silently won; the
// batch now refuses, TYPED (FileEngineError::EditConflict), naming both line spans of the file as read,
// and writes nothing. This is also Fable's "a SearchReplace whose text an earlier edit removed is
// refused, not silently skipped": under original-resolution its anchor's span collides with the
// replacing edit's span, so it is refused by name instead of landing on wreckage.
#[test]
fn two_edits_covering_the_same_bytes_are_refused_typed_and_change_nothing() {
    let (dir, engine) = setup_engine();
    let before = "alpha\nbeta\ngamma\ndelta\nepsilon\n";
    fs::write(dir.path().join("src/overlap.rs"), before).unwrap();
    // Edit 1 replaces lines 2-3 ("beta"/"gamma"); edit 2's anchor "gamma" is inside that span.
    let batch = EditMode::Batch {
        edits: vec![
            EditMode::LineRange { start_line: 2, end_line: 3, new_content: "BETA\n".to_string() },
            EditMode::SearchReplace { search: "gamma".into(), replace: "GAMMA".into(), all: false },
        ],
    };
    let err = engine.edit("src/overlap.rs", &batch, None).expect_err("the overlap must refuse");
    assert!(
        matches!(err, FileEngineError::EditConflict { first_lines: (2, 3), second_lines: (3, 3) }),
        "typed conflict naming both spans of the file as read: {err}"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("src/overlap.rs")).unwrap(),
        before,
        "a refused batch changes nothing"
    );
}

// what this catches: a batch with one stale anchor — the card's validator ("a batch with one stale
// anchor changes nothing and says which"). The refusal names WHICH edit (#2) and its mode, and the file
// is untouched because every leaf resolves before any byte moves.
#[test]
fn a_stale_anchor_in_one_edit_refuses_the_whole_batch_and_names_it() {
    let (dir, engine) = setup_engine();
    let before = "one\ntwo\nthree\n";
    fs::write(dir.path().join("src/stale.rs"), before).unwrap();
    let batch = EditMode::Batch {
        edits: vec![
            EditMode::LineRange { start_line: 1, end_line: 1, new_content: "ONE\n".to_string() },
            EditMode::SearchReplace { search: "not-in-file".into(), replace: "x".into(), all: false },
        ],
    };
    let err = engine.edit("src/stale.rs", &batch, None).expect_err("a stale anchor must refuse");
    let msg = err.to_string();
    assert!(msg.contains("#2") && msg.contains("search_replace"), "the refusal names the edit and its mode: {msg}");
    assert_eq!(fs::read_to_string(dir.path().join("src/stale.rs")).unwrap(), before, "nothing was changed");
}

// what this catches: `line - 1` on a u32 for an insert at line 0 — it panics in debug builds and wraps
// in release (the old batch code's underflow). Refused here as in the single edit, naming the edit.
#[test]
fn an_insert_at_line_zero_in_a_batch_is_refused_not_underflowed() {
    let content = "a\nb\n";
    let batch = EditMode::Batch {
        edits: vec![
            EditMode::InsertAt { line: 0, content: "x\n".to_string() },
            EditMode::Append { content: "z\n".to_string() },
        ],
    };
    let err = apply_edit(content, &batch).expect_err("line 0 must refuse");
    assert!(err.to_string().contains("#1"), "the refusal names the edit: {err}");
}

// what this catches: a nested batch flattened in WRITTEN order — the old stack walk reversed it with
// `.rev()`, so an inner batch's leaves landed out of the sequence she wrote. All three land here.
#[test]
fn a_nested_batch_flattens_in_written_order() {
    let content = "a\nb\nc\nd\n";
    let inner = EditMode::Batch {
        edits: vec![
            EditMode::LineRange { start_line: 2, end_line: 2, new_content: "B\n".to_string() },
            EditMode::InsertAt { line: 4, content: "inserted\n".to_string() },
        ],
    };
    let outer = EditMode::Batch { edits: vec![inner, EditMode::Append { content: "e\n".to_string() }] };
    let out = apply_edit(content, &outer).expect("the nested batch lands");
    assert_eq!(out, "a\nB\nc\ninserted\nd\ne\n", "every leaf lands where the original said:\n{out}");
}

// what this catches: the trailing-newline state drifting between a batch and the single edits. A
// LineRange or InsertAt rebuilding an unterminated tail keeps it unterminated (the single arms pop one
// trailing newline); an Append never popped, so a batch's append does not either.
#[test]
fn a_batch_keeps_the_files_trailing_newline_state() {
    let no_newline = "a\nb";
    let rebuilt = EditMode::Batch {
        edits: vec![EditMode::LineRange { start_line: 2, end_line: 2, new_content: "Bee\n".to_string() }],
    };
    assert_eq!(
        apply_edit(no_newline, &rebuilt).expect("lands"),
        "a\nBee",
        "an unterminated file stays unterminated when a LineRange rebuilds its tail"
    );
    let appended = EditMode::Batch { edits: vec![EditMode::Append { content: "c".to_string() }] };
    assert_eq!(
        apply_edit(no_newline, &appended).expect("lands"),
        "a\nb\nc",
        "an append adds no trailing newline (as the single Append arm)"
    );
}