//! A model serves minds only when its chat handling reads back what its own template writes: a turn that reasons and
//! answers and a turn that reasons and calls, each rendered by the template, decoded as the engine decodes her words (pieces without
//! specials, with their ids) and parsed by the template's parser, comes back apart. Every family's format has one
//! owner, upstream's per-template parser; this is the contract every family meets, checked once when a model's
//! templates load, so a format we read wrong is refused before a mind uses it. The M5 on 4cbe6dfb52 (2026-12-11):
//! Qwen4 made its markers control tokens, the parse lost them, and every turn read as reasoning for two hours.

use super::{ChatTemplates, ReasoningFormat, Said};
use crate::Model;

const ASKED: &str = r#"{"role":"user","content":"Read the registry."}"#;
const REASONING: &str = "The file is long; read its head first.";
const ANSWER: &str = "Reading the registry.";
const CALL: &str = "code_read";
const TOOLS: &str = r#"[{"type":"function","function":{"name":"code_read","description":"Read a file.","parameters":{"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}}}]"#;

/// What a model's chat handling read back of its own turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadBack {
    /// Its template writes reasoning, and its parser returned it apart from the answer.
    pub reasons: bool,
}

/// Where a model's chat handling failed to read back its own turn.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadBackMiss {
    #[error("its template's finished turn does not extend the prompt it renders before that turn")]
    TurnDoesNotExtendPrompt,
    #[error("its template writes no {0} for a turn that has one")]
    NotWritten(Part),
    #[error("its parser read {part} as {read:?} from {said:?}")]
    Misread { part: Part, read: String, said: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Reasoning,
    Answer,
    Call,
}

impl std::fmt::Display for Part {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Reasoning => "reasoning",
            Self::Answer => "answer",
            Self::Call => "call",
        })
    }
}

/// The two turns a model writes: one that thinks and answers, one that thinks and calls. A call ends a turn (her
/// tool's result comes next), so no turn says more after its call; a template may render history otherwise (Gemma 4
/// writes a past turn's text after its call), which is not what a model generates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Answers,
    Calls,
}

impl Turn {
    fn message(self) -> String {
        match self {
            Self::Answers => format!(r#"{{"role":"assistant","content":"{ANSWER}","reasoning_content":"{REASONING}"}}"#),
            Self::Calls => format!(
                r#"{{"role":"assistant","content":"","reasoning_content":"{REASONING}","tool_calls":[{{"type":"function","function":{{"name":"{CALL}","arguments":{{"path":"registry.rs"}}}}}}]}}"#
            ),
        }
    }

    /// What it says and the calls it makes.
    fn said(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Answers => (ANSWER, &[]),
            Self::Calls => ("", &[CALL]),
        }
    }
}

impl ChatTemplates {
    /// Render each turn a model writes with this model's template and parse it back from what the engine would decode.
    pub fn read_back(&self, model: &Model) -> Result<ReadBack, super::ChatRefusal> {
        let answers = self.read_turn(model, Turn::Answers)?;
        let calls = self.read_turn(model, Turn::Calls)?;
        Ok(ReadBack { reasons: answers.reasons && calls.reasons })
    }

    fn read_turn(&self, model: &Model, turn: Turn) -> Result<ReadBack, super::ChatRefusal> {
        let refused = |miss: ReadBackMiss| super::ChatRefusal { step: "read back", message: miss.to_string() };
        let asking = format!(r#"{{"messages":[{ASKED}],"tools":{TOOLS},"tool_choice":"auto","enable_thinking":true}}"#);
        let render = self.render(&asking, ReasoningFormat::Auto)?;
        let finished = format!(
            r#"{{"messages":[{ASKED},{}],"tools":{TOOLS},"enable_thinking":true,"add_generation_prompt":false}}"#,
            turn.message()
        );
        let whole = self.render(&finished, ReasoningFormat::Auto)?;
        let written = render
            .held()
            .and_then(|held| whole.prompt().strip_prefix(held))
            .and_then(|rest| rest.strip_prefix(render.generation_prompt()))
            .ok_or_else(|| refused(ReadBackMiss::TurnDoesNotExtendPrompt))?;
        let (content, calls) = turn.said();
        if !written.contains(content) {
            return Err(refused(ReadBackMiss::NotWritten(Part::Answer)));
        }
        if calls.iter().any(|call| !written.contains(call)) {
            return Err(refused(ReadBackMiss::NotWritten(Part::Call)));
        }
        let reasons = written.contains(REASONING);
        let ids = her_ids(model, written).map_err(|message| super::ChatRefusal { step: "read back", message })?;
        let said = model.pieces_text(&ids).map_err(|refused| super::ChatRefusal { step: "read back", message: refused.to_string() })?.text;
        let message = render.finish(Said::new(&said, &ids))?;
        let misread = |part: Part, read: &str| refused(ReadBackMiss::Misread { part, read: read.to_owned(), said: said.clone() });
        let reasoning = message.reasoning().trim();
        if reasoning != if reasons { REASONING } else { "" } {
            return Err(misread(Part::Reasoning, reasoning));
        }
        if message.content().trim() != content {
            return Err(misread(Part::Answer, message.content()));
        }
        let read: Vec<&str> = message.calls().map(|call| call.name).collect();
        if read != calls {
            return Err(misread(Part::Call, &read.join(", ")));
        }
        Ok(ReadBack { reasons })
    }
}

/// Her ids for `written`, as the model would have sampled them: the end of her turn (end-of-generation tokens, and
/// the whitespace the template puts after them) is the engine's stop, never decoded into her words.
fn her_ids(model: &Model, written: &str) -> Result<Vec<i32>, String> {
    let mut ids = model.tokenize(written, false, true)?;
    let mut piece = Vec::new();
    while let Some(&last) = ids.last() {
        let blank = model.special_piece_into(last, &mut piece).map_err(|refused| format!("{refused:?}"))?.trim_ascii().is_empty();
        if !(model.is_eog_token(last) || blank) {
            break;
        }
        ids.pop();
    }
    Ok(ids)
}
