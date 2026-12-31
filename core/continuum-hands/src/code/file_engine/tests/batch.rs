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

// what this catches (Fable's review of submission ff1c2762): on a file with NO final newline, an edit
// landing at the end of the file used to get its separator from each resolver alone, against the
// ORIGINAL — so a one-edit LineRange insert past the last line fused onto the unterminated tail
// ("a\nbc": the corruption this card exists to remove), and two end-of-file edits in one batch each
// prepended their own "\n" (a blank line nobody wrote). The splice loop now decides that separator
// once, against what is already written. Each row below asserts the batch equals the single edits.
#[test]
fn an_edit_landing_at_the_end_of_an_unterminated_file_gets_one_separator() {
    let no_newline = "a\nb";

    // Row 1: a one-edit batch whose LineRange inserts past the last line. Single edit gives "a\nb\nc".
    let row1 = EditMode::Batch {
        edits: vec![EditMode::LineRange { start_line: 3, end_line: 3, new_content: "c".to_string() }],
    };
    assert_eq!(apply_edit(no_newline, &row1).expect("lands"), "a\nb\nc", "row 1: no fused tail\n");

    // Row 2: a rebuilt last line followed by an append — the append rides the newline the rebuild
    // already wrote; no blank line between them.
    let row2 = EditMode::Batch {
        edits: vec![
            EditMode::LineRange { start_line: 2, end_line: 2, new_content: "c".to_string() },
            EditMode::Append { content: "d".to_string() },
        ],
    };
    assert_eq!(apply_edit(no_newline, &row2).expect("lands"), "a\nc\nd", "row 2: no blank line\n");

    // Row 3: two inserts at the same end-of-file position land in WRITTEN order (X then Y) — each
    // edit means what it meant against the file as read, which is this card's law. The first gets
    // the separator; the second sees a newline already written and adds none.
    let row3 = EditMode::Batch {
        edits: vec![
            EditMode::InsertAt { line: 3, content: "X".to_string() },
            EditMode::InsertAt { line: 3, content: "Y".to_string() },
        ],
    };
    assert_eq!(apply_edit(no_newline, &row3).expect("lands"), "a\nb\nX\nY", "row 3: written order, one separator each\n");

    // Row 4: an insert at EOF followed by an append — same rule as row 2 from the other side.
    let row4 = EditMode::Batch {
        edits: vec![
            EditMode::InsertAt { line: 3, content: "X".to_string() },
            EditMode::Append { content: "d".to_string() },
        ],
    };
    assert_eq!(apply_edit(no_newline, &row4).expect("lands"), "a\nb\nX\nd", "row 4: append rides the inserted line's newline\n");

    // The same rows, asserted against the single edits applied one at a time (rows 2 and 4;
    // row 3 is where sequential application shifts under itself — the batch preserves written order
    // against the file as read instead, which is the point of the card).
    let mut seq = no_newline.to_string();
    seq = apply_edit(&seq, &EditMode::LineRange { start_line: 2, end_line: 2, new_content: "c".to_string() }).unwrap();
    seq = apply_edit(&seq, &EditMode::Append { content: "d".to_string() }).unwrap();
    assert_eq!(apply_edit(no_newline, &row2).expect("lands"), seq, "row 2 equals the single edits one at a time\n");

    let mut seq = no_newline.to_string();
    seq = apply_edit(&seq, &EditMode::InsertAt { line: 3, content: "X".to_string() }).unwrap();
    seq = apply_edit(&seq, &EditMode::Append { content: "d".to_string() }).unwrap();
    assert_eq!(apply_edit(no_newline, &row4).expect("lands"), seq, "row 4 equals the single edits one at a time\n");
}