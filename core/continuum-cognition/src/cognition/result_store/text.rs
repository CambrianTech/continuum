//! How a tool result reads as text: its one rendering into what she is shown, and its header read back.

/// The text a tool result goes on as. A result whose bytes are mostly ONE multi-line string, at any depth (a file's
/// `content`, a shell's `stdout`, a failed job's log inside its checks), goes on as the rest of it on one line with that
/// string's place marked `<N lines below>`, then the string raw, with its real newlines: what the mind reads, counts,
/// pages and summarizes by lines is the text itself, not its JSON escape. Kept at the top level only, a failed job's
/// 293,722-char log nested in a `pr-checks` result went on escaped inside one line, and its summary's tail was the next
/// check's JSON, never cargo's failure section (Aiko, the M5, 2026-12-16). A result that holds structure (a list of
/// cards, of matches) goes on one field and one record per line ([`structured_lines`]). Anything else goes on as
/// compact JSON.
pub fn result_text(value: &serde_json::Value) -> String {
    let compact = value.to_string();
    let mut head = value.clone();
    match take_body(&mut head, compact.len()) {
        Some(body) => format!("{head}\n{body}"),
        None => structured_lines(value).unwrap_or(compact), // unwrap_or: a value with no structure is its own compact line
    }
}

/// Take from `value` the one multi-line string holding at least half of a result's `total` bytes, leaving its line
/// count in its place.
fn take_body(value: &mut serde_json::Value, total: usize) -> Option<String> {
    let (length, slot) = largest_string(value)?;
    let lines = match &*slot {
        serde_json::Value::String(text) if length * 2 >= total && text.contains('\n') => text.lines().count(),
        _ => return None,
    };
    match std::mem::replace(slot, serde_json::Value::String(format!("<{lines} lines below>"))) {
        serde_json::Value::String(body) => Some(body),
        _ => None,
    }
}

/// The longest string anywhere in `value`, with its length.
fn largest_string(value: &mut serde_json::Value) -> Option<(usize, &mut serde_json::Value)> {
    if let serde_json::Value::String(text) = &*value {
        return Some((text.len(), value));
    }
    match value {
        serde_json::Value::Array(items) => items.iter_mut().filter_map(largest_string).max_by_key(|(length, _)| *length),
        serde_json::Value::Object(map) => map.values_mut().filter_map(largest_string).max_by_key(|(length, _)| *length),
        _ => None,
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
