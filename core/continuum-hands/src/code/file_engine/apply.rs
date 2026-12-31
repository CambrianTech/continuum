//! Applying an edit, and reversing one.
use super::*;

/// Apply an EditMode to file content, producing the new content.
pub(super) fn apply_edit(content: &str, edit_mode: &EditMode) -> Result<String, FileEngineError> {
    match edit_mode {
        EditMode::LineRange {
            start_line,
            end_line,
            new_content,
        } => {
            let lines: Vec<&str> = content.lines().collect();
            let total = lines.len() as u32;

            if *start_line == 0 || *start_line > total + 1 {
                return Err(FileEngineError::EditFailed(format!(
                    "start_line {} out of range (1-{})",
                    start_line,
                    total + 1
                )));
            }
            // end_line past EOF is the universal "to end of file" idiom (sed, ed,
            // every editor) — and 65535 (u16 max) is the sentinel a tool-trained
            // model reflexively reaches for to mean "replace through the end".
            // CLAMP to the last line instead of rejecting: the reflexive whole-file
            // / to-EOF edit must LAND, not loop forever on "end_line out of range".
            // That reject was the live stall — personas re-emitted the identical
            // out-of-range edit turn after turn, never reached compile/run, and
            // confabulated success in prose. [[tool-ergonomics-meet-the-idiom]]
            let end_line = (*end_line).min(total);
            // end_line == start_line - 1 is a valid EMPTY range (pure insert before
            // start — e.g. start=1,end=0 clamped on an empty file). Only a range
            // that is genuinely inverted below that is an error.
            if end_line + 1 < *start_line {
                return Err(FileEngineError::EditFailed(format!(
                    "end_line {} is below start_line {} (inverted range)",
                    end_line, start_line
                )));
            }

            let start_idx = (*start_line - 1) as usize;
            let end_idx = end_line as usize;

            let mut result = String::new();

            // Lines before the range
            for line in &lines[..start_idx] {
                result.push_str(line);
                result.push('\n');
            }

            // Insert new content
            if !new_content.is_empty() {
                result.push_str(new_content);
                if !new_content.ends_with('\n') {
                    result.push('\n');
                }
            }

            // Lines after the range
            for line in &lines[end_idx..] {
                result.push_str(line);
                result.push('\n');
            }

            // Preserve trailing newline behavior
            if !content.ends_with('\n') && result.ends_with('\n') {
                result.pop();
            }

            Ok(result)
        }

        EditMode::SearchReplace {
            search,
            replace,
            all,
        } => {
            if !content.contains(search.as_str()) {
                // Indentation-tolerant fallback: the dominant miss cause is a model
                // reproducing lines from a numbered read with the indent dropped or
                // normalised (see `search_miss_report`). When the search block matches
                // exactly ONE contiguous run of file lines once per-line leading
                // whitespace is ignored, the intent is unambiguous — apply it, carrying
                // the FILE's real indentation onto the replacement. Glass-boxed live
                // 2026-08-08 (benchy-sympy-22840-n4): a citizen found the exact fix
                // site, wrote the right 3-line anchor with 0-indent, and the edit died
                // "nothing resembles it" — she then burned her act budget recovering.
                // Safety: ambiguous (2+) normalized matches still refuse with line
                // numbers, and the parse-refusal gate downstream still rejects an edit
                // that would break a parsing file.
                if let Some(result) = indent_tolerant_replace(content, search, replace)? {
                    return Ok(result);
                }
                return Err(FileEngineError::EditFailed(search_miss_report(
                    content, search,
                )));
            }

            // AN AMBIGUOUS EXACT ANCHOR IS A GUESS TOO (2026-09-21, Sahar on
            // pydata__xarray-7393): `replacen(.., 1)` took the FIRST of several verbatim
            // occurrences, so a 7-line hunk meant for `stack` landed inside
            // `reset_index`, where `product_vars` is undefined — a correct edit at the
            // wrong site, applied silently. The indent-tolerant path below already
            // refuses 2+ candidates with their line numbers; the exact path now holds
            // the same law. `all: true` is the explicit "every site" and stays.
            if !*all {
                let sites: Vec<usize> = content
                    .match_indices(search.as_str())
                    .map(|(at, _)| content[..at].matches('\n').count() + 1)
                    .collect();
                if sites.len() > 1 {
                    let shown: Vec<String> = sites.iter().map(|l| l.to_string()).collect();
                    return Err(FileEngineError::EditFailed(format!(
                        "SEARCH TEXT matches {} locations verbatim (starting at lines {}). \
                         Applying to the first would be a guess — Sahar's stack hunk landed in \
                         reset_index this way. Include more surrounding lines so the anchor is \
                         unique, address the site by number with a line_range edit, or pass \
                         all=true to change every occurrence on purpose.",
                        sites.len(),
                        shown.join(", ")
                    )));
                }
            }

            let result = if *all {
                content.replace(search.as_str(), replace.as_str())
            } else {
                content.replacen(search.as_str(), replace.as_str(), 1)
            };

            Ok(result)
        }

        EditMode::InsertAt {
            line,
            content: new_content,
        } => {
            let lines: Vec<&str> = content.lines().collect();
            let total = lines.len() as u32;

            if *line == 0 {
                return Err(FileEngineError::EditFailed(
                    "insert line 0 is invalid — lines are 1-based".to_string(),
                ));
            }
            // A line past EOF means "append at the end" (same to-EOF idiom as
            // LineRange above) — clamp instead of rejecting so the reflexive
            // append lands.
            let line = (*line).min(total + 1);
            let insert_idx = (line - 1) as usize;
            let mut result = String::new();

            for line_str in &lines[..insert_idx] {
                result.push_str(line_str);
                result.push('\n');
            }

            result.push_str(new_content);
            if !new_content.ends_with('\n') {
                result.push('\n');
            }

            for line_str in &lines[insert_idx..] {
                result.push_str(line_str);
                result.push('\n');
            }

            if !content.ends_with('\n') && result.ends_with('\n') {
                result.pop();
            }

            Ok(result)
        }

        EditMode::Append {
            content: new_content,
        } => {
            let mut result = content.to_string();
            if !result.ends_with('\n') && !result.is_empty() {
                result.push('\n');
            }
            result.push_str(new_content);
            Ok(result)
        }
        EditMode::Batch { edits } => apply_batch(content, edits),
    }
}

/// One leaf edit resolved against the ORIGINAL content: a half-open byte range plus its replacement.
/// `line_rebuilt` marks LineRange/InsertAt — the two kinds whose single-edit form preserves a file's
/// trailing-newline state by popping one trailing newline when the original had none (Append and
/// SearchReplace never did), so a batch reproduces each kind's own rule instead of inventing one.
struct ResolvedEdit {
    start: usize,
    end: usize,
    replacement: String,
    line_rebuilt: bool,
}

/// The file as she read it: its content plus the line map resolution needs. What travels together is
/// one struct (contract_shape's advice), so no resolver signature carries a loose primitive pair.
struct FileAsRead<'a> {
    content: &'a str,
    line_starts: Vec<usize>,
    total: usize,
}

/// Why one leaf could not be resolved against the file as read: text for HER to correct, which the
/// caller wraps with the edit's number and mode into a FileEngineError. Internal plumbing between the
/// private resolvers — nothing outside this module matches on it, so it carries no facts of its own.
struct Unresolvable(String);

/// A batch applies against the file as it was READ (card d3aa8219, design by Fable 2026-12-29): every
/// leaf edit resolves — against the ORIGINAL content — into a byte range plus its replacement; overlapping
/// ranges are refused naming both edits; the result is spliced once. No edit shifts under another, so each
/// means what it meant when she wrote it whatever order the batch lists them in, and any refusal leaves the
/// file untouched (the caller writes nothing on Err).
///
/// What this replaces: sequential application against shifting line numbers — the defect the card names.
/// The bottom-to-top order that came before traded one corruption for another (it broke a batch's own
/// order-dependence), gave edits without a line anchor a made-up position (`_ => 1`), and underflowed
/// `line - 1` for an InsertAt at line 0.
fn apply_batch(content: &str, edits: &[EditMode]) -> Result<String, FileEngineError> {
    // Byte offset of each line's first byte. A trailing newline does not start a new line (the same rule
    // `str::lines` uses), so an unterminated last line ends at content.len().
    let mut line_starts: Vec<usize> = vec![0];
    for (at, b) in content.bytes().enumerate() {
        if b == b'\n' && at + 1 < content.len() {
            line_starts.push(at + 1);
        }
    }
    let file = FileAsRead { content, line_starts, total: content.lines().count() };

    // Resolve every leaf against the ORIGINAL before any byte moves: an Err here means nothing is spliced.
    let mut resolved: Vec<ResolvedEdit> = Vec::new();
    resolve_leaves(&file, edits, &mut resolved)?;

    // Order for splicing AND refusing: by start; at an equal start a zero-width insert goes before any
    // range starting there ("insert at line N" means before line N); ties keep written order (stable).
    resolved.sort_by(|a, b| {
        a.start
            .cmp(&b.start)
            .then(((a.end == a.start) as u8).cmp(&((b.end == b.start) as u8)))
    });

    // Refuse overlapping spans. Sorted by start, adjacent pairs are all that can overlap: if every pair
    // passes (one end never runs past the next start), no later edit starts inside an earlier one.
    for pair in resolved.windows(2) {
        let (a, b) = (&pair[0], &pair[1]);
        if a.end > b.start {
            // Typed, not prose: the caller can match the conflict and re-anchor. The spans are lines of
            // the file AS READ — what she can act on; an internal byte offset is not.
            let span = |e: &ResolvedEdit| {
                let last = if e.end > e.start { e.end - 1 } else { e.end };
                (line_at(content, e.start), line_at(content, last))
            };
            return Err(FileEngineError::EditConflict { first_lines: span(a), second_lines: span(b) });
        }
    }

    // Splice once: copy the untouched bytes and emit each replacement where the original said it goes.
    let mut out = String::with_capacity(content.len());
    let mut cursor = 0usize;
    for edit in &resolved {
        out.push_str(&content[cursor..edit.start]);
        // The end-of-file separator is decided HERE, once (Fable's review of ff1c2762): an edit landing
        // at the end of an unterminated file needs a newline before its replacement — but only if what
        // has been written so far (the original's tail plus any earlier edits' output) does not already
        // end with one. Each resolver deciding this alone against the ORIGINAL double-counted it (two
        // inserts at EOF each prepended "\n": a blank line nobody wrote), and a LineRange insert past
        // the last line got none at all (it fused onto the unterminated tail: "a\nb" became "a\bc").
        if edit.start == content.len() && !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&edit.replacement);
        if edit.end > cursor {
            cursor = edit.end;
        }
    }
    out.push_str(&content[cursor..]);

    // Trailing-newline preservation, exactly as the single LineRange/InsertAt arms do it: a file that did
    // not end in a newline does not gain one from an edit that rebuilt its tail. Append and SearchReplace
    // never popped, so they do not here (their edits carry line_rebuilt = false).
    if !content.ends_with('\n')
        && out.ends_with('\n')
        && resolved.iter().any(|e| e.line_rebuilt && e.end == content.len())
    {
        out.pop();
    }
    Ok(out)
}

/// Flatten nested batches (written order) and resolve every leaf against the ORIGINAL content. The match
/// is exhaustive over the five modes — no wildcard arm, so a mode added later fails to compile here
/// instead of defaulting to something. Each leaf's `order` is its position in this flattened sequence:
/// what a refusal names when it says which edit.
fn resolve_leaves(
    file: &FileAsRead<'_>,
    edits: &[EditMode],
    out: &mut Vec<ResolvedEdit>,
) -> Result<(), FileEngineError> {
    for edit in edits {
        match edit {
            EditMode::Batch { edits } => resolve_leaves(file, edits, out)?,
            EditMode::LineRange { start_line, end_line, new_content } => {
                let order = out.len() + 1;
                match resolve_line_range(file, *start_line, *end_line, new_content) {
                    Ok(resolved_edit) => out.push(resolved_edit),
                    Err(detail) => return Err(batch_refusal(format!("#{order} (line_range): {}", detail.0))),
                }
            }
            EditMode::SearchReplace { search, replace, all } => {
                let order = out.len() + 1;
                match resolve_search_replace(file, search, replace, *all) {
                    Ok(ranges) => out.extend(ranges),
                    Err(detail) => return Err(batch_refusal(format!("#{order} (search_replace): {}", detail.0))),
                }
            }
            EditMode::InsertAt { line, content: inserted } => {
                let order = out.len() + 1;
                match resolve_insert_at(file, *line, inserted) {
                    Ok(resolved_edit) => out.push(resolved_edit),
                    Err(detail) => return Err(batch_refusal(format!("#{order} (insert_at): {}", detail.0))),
                }
            }
            EditMode::Append { content: added } => {
                out.push(resolve_append(file.content, added));
            }
        }
    }
    Ok(())
}

/// Resolve one LineRange against the original: a byte range covering lines start..=end through their
/// terminators, or a zero-width range at start when end < start (a pure insert before line N). The same
/// clamping and inversion laws as the single arm. An Err is the bare detail; the caller names the edit.
fn resolve_line_range(
    file: &FileAsRead<'_>,
    start_line: u32,
    end_line: u32,
    new_content: &str,
) -> Result<ResolvedEdit, Unresolvable> {
    let total = file.total;
    if start_line == 0 || start_line > total as u32 + 1 {
        return Err(Unresolvable(format!("start_line {start_line} out of range (1-{})", total + 1)));
    }
    // end_line past EOF is the universal "to end of file" idiom — clamp, as the single arm does.
    let end = end_line.min(total as u32);
    if end + 1 < start_line {
        return Err(Unresolvable(format!("end_line {end_line} is below start_line {start_line} (inverted range)")));
    }
    let start_byte = if start_line <= total as u32 {
        file.line_starts[(start_line - 1) as usize]
    } else {
        file.content.len() // an insert past the last line lands at EOF
    };
    let end_byte = if end >= start_line {
        // Cover the replaced lines through their terminators.
        let last = (end - 1) as usize;
        if last + 1 < file.line_starts.len() { file.line_starts[last + 1] } else { file.content.len() }
    } else {
        start_byte // an empty range is a pure insert before start_line
    };
    let mut replacement = String::new();
    if !new_content.is_empty() {
        replacement.push_str(new_content);
        if !replacement.ends_with('\n') {
            replacement.push('\n');
        }
    }
    Ok(ResolvedEdit { start: start_byte, end: end_byte, replacement, line_rebuilt: true })
}

/// Resolve one SearchReplace against the original: every match becomes its own range. Missing text is
/// the same miss report the single edit gives; an ambiguous anchor without all=true refuses there too —
/// applying to the first would be a guess. (The indent-tolerant fallback stays out of batches: it
/// rewrites whole files, which is not what a resolved byte range can do.) An Err is the bare detail;
/// the caller names the edit.
fn resolve_search_replace(
    file: &FileAsRead<'_>,
    search: &str,
    replace: &str,
    all: bool,
) -> Result<Vec<ResolvedEdit>, Unresolvable> {
    let content = file.content;
    if search.is_empty() {
        return Err(Unresolvable("empty search text".to_string()));
    }
    let sites: Vec<usize> = content.match_indices(search).map(|(at, _)| at).collect();
    if sites.is_empty() {
        // The same miss report the single edit gives — near-miss line numbers, never silence.
        return Err(Unresolvable(search_miss_report(content, search)));
    }
    if !all && sites.len() > 1 {
        // An ambiguous anchor is a guess too — the same law the single SearchReplace arm holds.
        let shown: Vec<String> = sites
            .iter()
            .map(|at| (content[..*at].matches('\n').count() + 1).to_string())
            .collect();
        return Err(Unresolvable(format!(
            "SEARCH TEXT matches {} locations verbatim (starting at lines {}) — applying to the first would be a guess; include more surrounding lines so the anchor is unique, or pass all=true to change every occurrence on purpose",
            sites.len(),
            shown.join(", ")
        )));
    }
    Ok(sites
        .into_iter()
        .map(|start| ResolvedEdit {
            start,
            end: start + search.len(),
            replacement: replace.to_string(),
            line_rebuilt: false,
        })
        .collect())
}

/// Resolve one InsertAt against the original: a zero-width range at the byte before which she inserts.
/// An Err is the bare detail; the caller names the edit.
fn resolve_insert_at(
    file: &FileAsRead<'_>,
    line: u32,
    inserted: &str,
) -> Result<ResolvedEdit, Unresolvable> {
    if line == 0 {
        // Refused here as in the single edit — and with no `line - 1` anywhere near a u32 underflow.
        return Err(Unresolvable("line 0 is invalid — lines are 1-based".to_string()));
    }
    // A line past EOF means "append at the end" (the same idiom as the single edit): clamp.
    let at = line.min(file.total as u32 + 1);
    let pos = if at <= file.total as u32 { file.line_starts[(at - 1) as usize] } else { file.content.len() };
    // The end-of-file separator is NOT decided here — the splice loop owns that fact, so two inserts at
    // an unterminated EOF cannot each prepend a newline. This resolver supplies only the text.
    let mut inserted_text = String::from(inserted);
    if !inserted_text.ends_with('\n') {
        inserted_text.push('\n');
    }
    Ok(ResolvedEdit { start: pos, end: pos, replacement: inserted_text, line_rebuilt: true })
}

/// Resolve one Append against the original: a zero-width range at EOF carrying exactly the text. The
/// separator before it on an unterminated file is decided by the splice loop — the single owner of that
/// fact — so an append after another end-of-file edit cannot double the newline, and nothing is added
/// after the text (as the single Append arm never did).
fn resolve_append(content: &str, added: &str) -> ResolvedEdit {
    ResolvedEdit { start: content.len(), end: content.len(), replacement: added.to_string(), line_rebuilt: false }
}

/// A batch refusal that says which edit and why, and states the one fact she needs after a refusal:
/// nothing was changed. These are dead ends for her to correct, not outcomes for a caller to match;
/// the overlap conflict IS typed ([`FileEngineError::EditConflict`]) because a caller can act on it.
fn batch_refusal(detail: String) -> FileEngineError {
    let message = format!("{detail} — the batch changed nothing");
    FileEngineError::EditFailed(message)
}

/// The 1-based line a byte offset falls on. An offset at content.len() after a trailing newline names
/// the phantom line after EOF — an append's position, per [`FileEngineError::EditConflict`]'s contract.
fn line_at(content: &str, at: usize) -> u32 {
    (content[..at].matches('\n').count() + 1) as u32
}

/// Simple reverse diff application.
///
/// Extracts removed lines from the diff and added lines from the original,
/// reconstructing the previous content. This handles the common case where
/// the undo target was the most recent change.
pub(super) fn apply_reverse_simple(current: &str, reverse_diff: &FileDiff) -> String {
    if reverse_diff.hunks.is_empty() {
        // No hunks: the change altered nothing, so the file as it stands IS its undo.
        return current.to_string();
    }

    // Simple approach: use the unified diff lines.
    // Lines starting with '-' in the reverse diff are what to remove from current.
    // Lines starting with '+' in the reverse diff are what to add.
    // Lines starting with ' ' are context (unchanged).
    let mut result_lines: Vec<String> = Vec::new();
    let current_lines: Vec<&str> = current.lines().collect();
    let mut current_idx = 0;

    for hunk in &reverse_diff.hunks {
        let hunk_start = (hunk.old_start as usize).saturating_sub(1);

        // Copy lines before this hunk
        while current_idx < hunk_start && current_idx < current_lines.len() {
            result_lines.push(current_lines[current_idx].to_string());
            current_idx += 1;
        }

        // Process hunk content
        for line in hunk.content.lines() {
            if let Some(stripped) = line.strip_prefix('+') {
                // Add this line (it's being added by the reverse)
                result_lines.push(stripped.to_string());
            } else if let Some(_stripped) = line.strip_prefix('-') {
                // Skip this line (it's being removed by the reverse)
                current_idx += 1;
            } else if let Some(stripped) = line.strip_prefix(' ') {
                // Context line
                result_lines.push(stripped.to_string());
                current_idx += 1;
            }
        }
    }

    // Copy remaining lines
    while current_idx < current_lines.len() {
        result_lines.push(current_lines[current_idx].to_string());
        current_idx += 1;
    }

    let mut result = result_lines.join("\n");
    if current.ends_with('\n') && !result.ends_with('\n') {
        result.push('\n');
    }

    result
}

/// Extract added content from a diff (lines starting with '+').
/// Used for reconstructing files on undo of delete.
pub(super) fn extract_added_content(diff: &FileDiff) -> String {
    let mut lines = Vec::new();
    for hunk in &diff.hunks {
        for line in hunk.content.lines() {
            if let Some(stripped) = line.strip_prefix('+') {
                lines.push(stripped);
            }
        }
    }
    let mut result = lines.join("\n");
    if !result.is_empty() && !result.ends_with('\n') {
        result.push('\n');
    }
    result
}
