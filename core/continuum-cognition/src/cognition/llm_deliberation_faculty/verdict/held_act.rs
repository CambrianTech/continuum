//! An act of hers that did not land: her generation ended before what she was composing was
//! committed. The one owner of how such an act is told to her (the fact in her working memory),
//! reported (the note routed in its place) and probed, so a cut and a runaway repeat are each
//! told as what happened, never as the other.

use crate::ai::types::{CallEnding, FinishReason, GenerationEnd, ToolCall};
use crate::cognition::tool_executor::command_executor::ReportedNote;
use crate::cognition::working_memory::WorkingMemory;

/// Why her act was held before it landed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    /// The output limit ended her generation inside it.
    Cut,
    /// The engine halted her answer as a runaway repeat. Not a limit: a longer allowance only
    /// repeats longer (Aiko on the M5, 2026-12-06: told "cut" at 1,343 of 49,809 tokens, she
    /// wrote the same 82-token passage 13 times again every act).
    Repeated,
}

impl Held {
    /// The note reported in place of the act.
    fn note(self) -> ReportedNote {
        match self {
            Self::Cut => ReportedNote::CutAtLimit,
            Self::Repeated => ReportedNote::Repeated,
        }
    }

    /// The reported call's id.
    fn id(self) -> &'static str {
        match self {
            Self::Cut => "tool-attempt-cut-at-limit",
            Self::Repeated => "tool-attempt-repeated",
        }
    }
}

/// Her held act: why it was held and what she was composing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldAct {
    held: Held,
    composing: String,
}

impl HeldAct {
    /// Her calls when their generation's end held them: a repeat before a cut (the engine reports
    /// one end per generation; a marker on a call can name its own). None when none was held.
    pub(crate) fn of_calls(calls: &[ToolCall], end: GenerationEnd) -> Option<Self> {
        let held_by = |ending: CallEnding| calls.iter().any(|call| call.ending(end) == ending);
        let held = match (held_by(CallEnding::Repeated), held_by(CallEnding::Cut)) {
            (true, _) => Held::Repeated,
            (false, true) => Held::Cut,
            (false, false) => return None,
        };
        Some(Self { held, composing: calls.iter().map(|call| format!("{}({})", call.name, call.input)).collect() }) // cold: only a generation the engine cut or halted, which is held and reported, never executed
    }

    /// Her text when its generation's end held it: an answer cut or halted is never an utterance.
    pub(crate) fn of_text(text: &str, finish: FinishReason) -> Option<Self> {
        let held = match finish {
            FinishReason::Length => Held::Cut,
            FinishReason::Repeated => Held::Repeated,
            FinishReason::Stop | FinishReason::ToolUse | FinishReason::Error | FinishReason::Unreported => return None,
        };
        Some(Self { held, composing: text.to_string() }) // cold: only a generation the engine cut or halted, which is held and reported, never executed
    }

    pub(crate) fn held(&self) -> Held {
        self.held
    }

    /// The record she reads: that it did not land, why, and what she was composing at the codec's
    /// level (`continuum_context::levels`, its head and tail with the count between), never a cut
    /// chosen here. Its opening words are what her note's teaching points her to.
    pub(crate) fn fact(&self) -> String {
        let summary = continuum_context::levels::summarize(&self.composing, continuum_context::levels::Shape::Output);
        let composing = match summary.as_deref() {
            Some(level) => level,
            None => &self.composing, // no summary of its shape is smaller: the payload is its own level
        };
        match self.held {
            Held::Cut => format!(
                "my last act was CUT at the output limit after {} chars before a tool call was committed — it did not land, nothing ran. I was composing: {composing}",
                self.composing.chars().count()
            ),
            Held::Repeated => format!(
                "my last act was HALTED: what I was writing became one passage repeating itself over and over, so nothing ran. No limit cut it; written the same way it loops the same way. I say each thing once, shorter. I was composing: {composing}"
            ),
        }
    }

    /// Record her fact (a mind with no working memory has nowhere to keep it) and the call reported
    /// in the act's place: reported, never executed.
    pub(crate) fn into_report(self, memory: Option<&WorkingMemory>) -> ToolCall {
        if let Some(memory) = memory {
            memory.record_fact(&self.fact());
        }
        ToolCall { id: self.held.id().to_string(), name: self.held.note().name().to_string(), input: serde_json::json!({}) } // cold: only a generation the engine cut or halted, which is held and reported, never executed
    }
}
