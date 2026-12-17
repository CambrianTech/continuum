//! The summary level of a result that carries several outputs (a CI result with a log per failed
//! job): its structure, then each output at its own `Output` level under a line that names it and
//! reopens it by its lines (`continuum_context::levels::Shape::Outputs`). Built from the typed
//! spans the executor decoded (`ToolOutput::parts`), never from the markers in the text. Card
//! 51939960: a 536k-char `pr-checks` result's summary was the first job's start and GitHub's token
//! permissions, with every failure in the elided middle (the M5, 2026-12-11).

use crate::ai::types::ResultCustody;
use crate::cognition::act_observe::Observation;
use crate::cognition::result_store::reopen::Reopen;
use continuum_context::levels::{summarize, Part, Shape};

/// `None` for a result of one output, or one whose whole is not its content (a pointer, unsaved):
/// its level is the single-output rule's.
pub(super) fn outputs_level(text: &str, act: &Observation) -> Option<String> {
    let ResultCustody::Whole { handle } = &act.output.result.custody else { return None };
    let parts = &act.output.parts;
    let first = parts.first().filter(|_| parts.len() >= 2)?;
    let saved: Vec<&str> = text.split('\n').collect();
    // Lines are numbered from 1 and each part's header is the line before its first.
    let lines_of = |start: usize, end: usize| saved.get(start - 1..end).map(|lines| lines.join("\n"));
    let (status, skeleton) = saved.get(..first.lines.start.saturating_sub(2))?.split_first()?;
    let mut named = vec![((*status).to_owned(), skeleton.join("\n"))];
    for part in parts {
        let end = part.lines.end?;
        let reopen = Reopen::Lines { output: handle, range: part.lines };
        named.push((format!("[{}: lines {}-{end}; reopen with {reopen}]", part.path, part.lines.start), lines_of(part.lines.start, end)?));
    }
    let shown: Vec<Part<'_>> = named.iter().map(|(header, text)| Part { header, text }).collect();
    summarize(text, Shape::Outputs(&shown))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{ToolCall, ToolResult};
    use crate::cognition::act_observe::{ActStatus, ToolOutput, ToolVerb};
    use crate::cognition::result_store::result_text;
    use crate::cognition::tool_executor::answer::{body_line, render, Status};

    // what this catches (card 51939960, PR 6384's `pr-checks` on the M5 2026-12-11): a result of
    // several logs summarized as one text, its two ends the first log's start and the last one's
    // runner cleanup, every failure in the elided middle; and a part's reopen range off its lines.
    #[test]
    fn each_log_keeps_its_own_ends_and_reopens_by_its_lines() {
        let log = |name: &str, failure: &str| {
            let mut lines: Vec<String> = (0..400).map(|n| format!("{name} step {n} ran fine")).collect();
            lines.push(failure.to_owned());
            lines.join("\n")
        };
        let value = serde_json::json!({ "number": 6384, "checks": [
            { "name": "clippy", "log": log("clippy", "error: could not compile `continuum-kernel` due to 4 previous errors") },
            { "name": "ratchets", "log": log("ratchets", "test result: FAILED. 132 passed; 6 failed") },
            { "name": "ts-rs", "log": log("ts-rs", "The combined Rust job concluded 'failure'.") },
        ]});
        let input = serde_json::json!({ "pr": 6384 });
        let shown = result_text(&value);
        let text = render(Status::Failed, "code/github/pr-checks", &input, None, &shown.text, None);
        let start = body_line(Status::Failed, "code/github/pr-checks", &input, None);
        let parts: Vec<_> = shown.parts.into_iter().map(|part| part.saved_at(start)).collect();
        let act = Observation {
            call: ToolCall { id: "c".into(), name: "code/github/pr-checks".into(), input },
            output: ToolOutput {
                image: None,
                additional_images: None,
                result: ToolResult { tool_use_id: "c".into(), content: text.clone(), is_error: Some(true), custody: ResultCustody::Whole { handle: "h".into() } },
                verb: ToolVerb::classify("code/github/pr-checks"),
                paths: Vec::new(),
                verdict: Default::default(),
                parts: parts.clone(),
            },
            status: ActStatus::Executed,
        };
        let level = outputs_level(&text, &act).expect("a smaller level");
        assert!(level.chars().count() < text.chars().count());
        for needle in ["4 previous errors", "132 passed; 6 failed", "concluded 'failure'", "checks[1].log: lines"] {
            assert!(level.contains(needle), "{needle} missing from:\n{level}");
        }
        let saved: Vec<&str> = text.split('\n').collect();
        for part in &parts {
            let end = part.lines.end.expect("a closed range");
            assert!(saved[part.lines.start - 1].ends_with("step 0 ran fine"));
            assert!(!saved[end - 1].contains("ran fine"), "the range ends on the log's last line");
        }
    }
}
