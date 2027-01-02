//! What a chat template writes into a prompt to declare a set of tools, as text.
//!
//! A tool a mind gains after her prompt began is callable (`tail_tools`: the parser and grammar take it) and is not
//! in the list her prompt opens with. Told of it any other way she does not call it. The M5, 2027-01-02, build
//! 7d8ad95994, the served Qwen4 template, one fixed request, three runs each: the tool in the opening list, called 3
//! of 3; riding the tail with its manual and its JSON signature in the tool result, 0 of 3, and 0 of 4 with the
//! grammar removed; riding the tail with the text below in that same result, 4 of 4.
//!
//! The form is the template's, so it is read from the template: one stub conversation rendered with the tools and
//! without, and the single run of text the tools add. Nothing here knows any template's words.

use super::{ChatRefusal, ChatTemplates, ReasoningFormat};

/// Stub contents no template writes and no tool schema holds (private-use characters).
const SYSTEM: &str = "\u{E002}";
const ASK: &str = "\u{E003}";

impl ChatTemplates {
    /// The text this template adds to a prompt for `tools` (a JSON array of OpenAI tools), without the wrapper of the
    /// message it puts it in. `None` when the template's answer is not one clean run of text: the same conversation
    /// renders differently twice, the tools change the prompt in more than one place, add nothing, or what they add
    /// holds a piece of the template's message framing.
    pub fn declares(&self, tools: &str) -> Result<Option<String>, ChatRefusal> {
        let stub = format!(r#"{{"role":"system","content":"{SYSTEM}"}},{{"role":"user","content":"{ASK}"}}"#);
        let plain = format!(r#"{{"messages":[{stub}]}}"#);
        let (first, again) = (self.render(&plain, ReasoningFormat::Auto)?, self.render(&plain, ReasoningFormat::Auto)?);
        if first.prompt() != again.prompt() {
            return Ok(None); // a template that writes a clock or a drawn id: its difference is not its tools
        }
        let tooled = self.render(&format!(r#"{{"messages":[{stub}],"tools":{tools}}}"#), ReasoningFormat::Auto)?;
        Ok(added(first.prompt(), tooled.prompt()))
    }
}

/// The one run `with` holds that `without` does not, less the wrapper `without` puts around its system message.
fn added(without: &str, with: &str) -> Option<String> {
    // The end first: a template that puts its tools in a message of their own ahead of hers repeats that message's
    // opening, and matched from the front the run would begin part way through it.
    let (a, b) = (without.as_bytes(), with.as_bytes());
    let mut end = a.iter().rev().zip(b.iter().rev()).take_while(|(x, y)| x == y).count();
    while !without.is_char_boundary(a.len() - end) {
        end -= 1;
    }
    let mut start = a[..a.len() - end].iter().zip(b).take_while(|(x, y)| x == y).count();
    while !without.is_char_boundary(start) {
        start -= 1;
    }
    if start + end != a.len() || b.len() < a.len() {
        return None; // more than one place changed
    }
    let run = &with[start..b.len() - end];
    let (system, ask) = (without.find(SYSTEM)?, without.find(ASK)?);
    let (open, close, after) = (&without[..system], without.get(system + SYSTEM.len()..ask)?, &without[ask + ASK.len()..]);
    // In a message of its own the run carries that message's opening and the start of its close: both come off.
    let body = match run.strip_prefix(open) {
        Some(body) => {
            let shared = (0..=close.len()).rev().filter(|at| close.is_char_boundary(*at)).find(|at| body.ends_with(&close[..*at]))?;
            &body[..body.len() - shared]
        }
        None => run,
    };
    let body = body.trim();
    let framing = [open, close, after];
    let mut lines = framing.into_iter().flat_map(str::lines).map(str::trim).filter(|piece| !piece.is_empty());
    let framed = lines.any(|piece| body.contains(piece)) || framing.into_iter().flat_map(markers).any(|marker| body.contains(marker));
    (!body.is_empty() && !body.contains(SYSTEM) && !body.contains(ASK) && !framed).then(|| body.to_owned())
}

/// The delimiters in a piece of message framing: each bracketed run with no space in it (`<|im_start|>`, `</s>`,
/// `[INST]`). A role name beside one (`<|im_start|>system`) is a word a declaration may use; the delimiter is not.
fn markers(framing: &str) -> impl Iterator<Item = &str> {
    framing.char_indices().filter_map(move |(at, open)| {
        let close = match open {
            '<' => '>',
            '[' => ']',
            _ => return None,
        };
        let rest = &framing[at..];
        let end = rest.find(|c: char| c == close || c.is_whitespace() || (c == open && !rest.starts_with(c)))?;
        rest[end..].starts_with(close).then(|| &rest[..end + close.len_utf8()]).filter(|marker| marker.len() > 2)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the three shapes a template gives its tools, and the ones that are not an answer. Tools in
    // a message of their own ahead of hers (the served Qwen4 template: matched from the front, the run began inside
    // that message's opening and carried role markers into her view); tools inside her system message; and a
    // change in two places, nothing added, or framing left in the run, each of which says nothing rather than a guess.
    #[test]
    fn the_run_the_tools_add_is_read_without_its_message_framing() {
        let turn = |system: &str, ask: &str| format!("<s>system\n{system}</s>\n<s>user\n{ask}</s>\n<s>assistant\n");
        let plain = turn(SYSTEM, ASK);
        let own = format!("<s>system\n# Tools\n{{\"name\":\"key\"}}</s>\n{plain}");
        assert_eq!(added(&plain, &own).as_deref(), Some("# Tools\n{\"name\":\"key\"}"), "a message of its own");
        let inside = turn(&format!("# Tools\n{{\"name\":\"key\"}}\n\n{SYSTEM}"), ASK);
        assert_eq!(added(&plain, &inside).as_deref(), Some("# Tools\n{\"name\":\"key\"}"), "inside her system message");
        let twice = turn(&format!("# Tools\n\n{SYSTEM}"), &format!("{ASK} (tools: key)"));
        assert_eq!(added(&plain, &twice), None, "two places changed");
        assert_eq!(added(&plain, &plain), None, "nothing added");
        let framed = format!("<s>tools\nkey</s>\n<s>user\nmore</s>\n{plain}");
        assert_eq!(added(&plain, &framed), None, "the run holds a piece of the framing");
        // a role delimiter alone, on no line of its own: no whole framing line is in the run, the delimiter is
        let role = |system: &str, ask: &str| format!("<|im_start|>system\n{system}<|im_end|>\n<|im_start|>user\n{ask}<|im_end|>\n<|im_start|>assistant\n");
        let delimited = role(&format!("# Tools for the user <|im_start|> key\n\n{SYSTEM}"), ASK);
        assert_eq!(added(&role(SYSTEM, ASK), &delimited), None, "a standalone role delimiter");
        let worded = role(&format!("# Tools to assist the user and system\n<tools>\nkey\n</tools>\n\n{SYSTEM}"), ASK);
        assert_eq!(added(&role(SYSTEM, ASK), &worded).as_deref(), Some("# Tools to assist the user and system\n<tools>\nkey\n</tools>"), "role words and its own tags are the declaration's to use");
    }
}
