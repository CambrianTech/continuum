//! The text a tool result goes on as, from its typed value: what the mind reads, counts and
//! pages by lines. Moved out of `result_store.rs` (at 1,000 lines), card 51939960.

use std::fmt;

/// One step from a result's root toward a value inside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    Key(String),
    Index(usize),
}

/// Where a part sits in its result: the keys and indexes from the root to one multi-line string.
/// Typed, so nothing reads it back from text; rendered only to tell her what a part is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PartPath(pub Vec<Segment>);

impl fmt::Display for PartPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, segment) in self.0.iter().enumerate() {
            match segment {
                Segment::Key(key) if i == 0 => write!(f, "{key}")?,
                Segment::Key(key) => write!(f, ".{key}")?,
                Segment::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

/// One output inside a result's text: its path, the index of its first line in the text
/// (0-based) and how many lines it has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextPart {
    pub path: PartPath,
    pub first_line: usize,
    pub lines: usize,
}

impl TextPart {
    /// This part in the saved whole, whose body (this text) begins at line `body_line` (0-based):
    /// its lines numbered as a reopen reads them, from 1.
    pub fn saved_at(self, body_line: usize) -> ResultPart {
        let start = body_line + self.first_line + 1;
        ResultPart { path: self.path, lines: super::LineRange { start, end: Some(start + self.lines.saturating_sub(1)) } }
    }
}

/// One output of a saved result: its path and its lines in the saved whole, numbered from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultPart {
    pub path: PartPath,
    pub lines: super::LineRange,
}

/// A result's text and, when it carries several outputs, where each one lies in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResultText {
    pub text: String,
    pub parts: Vec<TextPart>,
}

/// The text a tool result goes on as. A result object whose bytes are mostly ONE string field
/// (a file's `content`, a shell's `stdout`) is rendered as its scalar fields on one line, then
/// that field's text raw, with its real newlines: what the mind reads, counts and pages by
/// lines is the text itself, not its JSON escape. A result that carries SEVERAL multi-line strings
/// (a CI result with a log per failed job) goes on as its structure with each of them replaced by
/// a marker, then each one raw under a line naming its path, and says where each lies
/// ([`ResultText::parts`]): kept inside its record, every log was one JSON line and the result's
/// ends were the ends of none of them (a 536k-char `pr-checks`, the M5, 2026-12-11). A result
/// that holds structure (a list of cards, of matches) goes on one field and one record per line
/// ([`structured_lines`]). Anything else goes on as compact JSON.
pub fn result_text(value: &serde_json::Value) -> ResultText {
    let whole = |text: String| ResultText { text, parts: Vec::new() };
    let compact = value.to_string();
    if let Some(object) = value.as_object() {
        let body = object.iter().filter_map(|(k, v)| v.as_str().map(|s| (k, s))).max_by_key(|(_, s)| s.len());
        if let Some((body_key, body)) = body.filter(|(_, body)| body.len() * 2 >= compact.len() && body.contains('\n')) {
            let mut head = serde_json::Map::new();
            for (k, v) in object {
                if k != body_key {
                    head.insert(k.clone(), v.clone());
                }
            }
            head.insert(body_key.clone(), serde_json::Value::String(format!("<{} lines below>", body.lines().count())));
            return whole(format!("{}\n{body}", serde_json::Value::Object(head)));
        }
    }
    let mut leaves = Vec::new();
    let mut skeleton = value.clone();
    collect_leaves(&mut skeleton, &mut Vec::new(), &mut leaves);
    if leaves.len() < 2 {
        return whole(structured_lines(value).unwrap_or(compact)); // unwrap_or: a value with no structure is its own compact line
    }
    let mut text = structured_lines(&skeleton).unwrap_or_else(|| skeleton.to_string()); // unwrap_or: a skeleton with no structure is its own compact line
    let mut line_count = text.lines().count();
    let total = leaves.len();
    let mut parts = Vec::with_capacity(total);
    for (n, (path, body)) in leaves.into_iter().enumerate() {
        let body = body.strip_suffix('\n').unwrap_or(&body); // unwrap_or: a body with no final newline is whole as it is
        let lines = body.split('\n').count();
        text.push_str(&format!("\n[part {} of {total}: {path}, {lines} lines]\n", n + 1));
        line_count += 1;
        parts.push(TextPart { path, first_line: line_count, lines });
        text.push_str(body);
        line_count += lines;
    }
    ResultText { text, parts }
}

/// Every multi-line string inside `value`, in its order, each replaced in place by the marker
/// that names it, with its path.
fn collect_leaves(value: &mut serde_json::Value, at: &mut Vec<Segment>, leaves: &mut Vec<(PartPath, String)>) {
    use serde_json::Value;
    match value {
        Value::String(s) if s.contains('\n') => {
            let marker = format!("<part {}: {} lines below>", leaves.len() + 1, s.lines().count());
            leaves.push((PartPath(at.clone()), std::mem::replace(s, marker)));
        }
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                at.push(Segment::Index(index));
                collect_leaves(item, at, leaves);
                at.pop();
            }
        }
        Value::Object(map) => {
            for (key, field) in map.iter_mut() {
                at.push(Segment::Key(key.clone()));
                collect_leaves(field, at, leaves);
                at.pop();
            }
        }
        _ => {}
    }
}

/// The scalar fields [`result_text`] put on a result's first line (a file read's
/// `file_path`, `total_lines`, `start_line`…), read back from the text a mind was shown.
/// The header has two places, named, never a count of lines: a result handed back whole opens
/// with it, and a stored head (`ResultCustody::Pointer`) opens with its one-line pointer and then
/// the header. `None` for a result that went on as something other than one JSON object line
/// (one record per line, or not an object).
pub fn result_scalars(shown: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let (opening, rest) = shown.split_once('\n').unwrap_or((shown, "")); // unwrap_or: a one-line result is all opening
    let after_pointer = rest.split('\n').next();
    std::iter::once(opening).chain(after_pointer).find_map(|line| {
        let line = line.trim_start();
        if !line.starts_with('{') {
            return None;
        }
        match serde_json::from_str::<serde_json::Value>(line) {
            Ok(serde_json::Value::Object(map)) => Some(map),
            _ => None,
        }
    })
}

/// A value that holds structure, one field and one element per line: an object's fields each on a
/// line, an array's elements (records, or scalars such as paths and ids) one compact element per
/// line. A SHAPE rule, never a size: a line is then one card, one match or one path, so a level of
/// the result keeps whole elements and the rest pages by line (compact, a board of 776 cards was
/// ONE 198k-char line she could read none of, the M5, 2026-10-16). `None` for a value with no
/// structure inside (scalars only): its compact line is already its smallest legible form.
fn structured_lines(value: &serde_json::Value) -> Option<String> {
    use serde_json::Value;
    let structured = |v: &Value| v.is_object() || v.is_array();
    let records = |items: &[Value]| -> String {
        let lines: Vec<String> = items.iter().map(Value::to_string).collect();
        format!("[\n{}\n]", lines.join(",\n"))
    };
    match value {
        Value::Array(items) if !items.is_empty() => Some(records(items)),
        Value::Object(map) if map.values().any(structured) => {
            let fields: Vec<String> = map
                .iter()
                .map(|(key, field)| {
                    let rendered = match field {
                        Value::Array(items) if !items.is_empty() => records(items),
                        other => other.to_string(),
                    };
                    format!("{}:{rendered}", Value::String(key.clone()))
                })
                .collect();
            Some(format!("{{\n{}\n}}", fields.join(",\n")))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a result of ONE multi-line body (a read, a shell) changing bytes; every
    // saved output, line count and reopen of today's results depends on this text.
    #[test]
    fn one_body_goes_on_as_it_did() {
        let stdout = "the first line of output\nthe second line of output\nthe third line of output";
        let value = serde_json::json!({ "exit_code": 0, "stdout": stdout });
        let shown = result_text(&value);
        assert_eq!(shown.text, format!("{{\"exit_code\":0,\"stdout\":\"<3 lines below>\"}}\n{stdout}"));
        assert!(shown.parts.is_empty());
    }

    // what this catches (card 51939960): several logs kept inside their records as one JSON line
    // each, so no log's own ends were any line's; and a part whose span is off by one line.
    #[test]
    fn several_logs_go_on_each_whole_with_its_lines() {
        let value = serde_json::json!({ "checks": [
            { "name": "a", "log": "a1\na2" },
            { "name": "b", "log": "b1\nb2\nb3\n" },
        ]});
        let shown = result_text(&value);
        let lines: Vec<&str> = shown.text.split('\n').collect();
        let read = |part: &TextPart| lines[part.first_line..part.first_line + part.lines].join("\n");
        assert_eq!(shown.parts.len(), 2);
        assert_eq!(shown.parts[0].path.to_string(), "checks[0].log");
        assert_eq!(read(&shown.parts[0]), "a1\na2");
        assert_eq!(read(&shown.parts[1]), "b1\nb2\nb3");
        assert_eq!(lines[shown.parts[1].first_line - 1], "[part 2 of 2: checks[1].log, 3 lines]");
        assert!(shown.text.starts_with("{\n\"checks\":[\n{\"log\":\"<part 1: 2 lines below>\",\"name\":\"a\"}"), "{}", shown.text);
    }
}
