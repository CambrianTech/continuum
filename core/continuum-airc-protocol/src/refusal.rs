//! A refused command as it crosses a seam: in-process from the executor to the client a mind
//! calls through, and over the grid on [`AircCommandResponse::Error`](crate::AircCommandResponse).
//!
//! The kernel builds a refusal only with its next moves (`sdk_codegen::Refusal`, each call from a
//! verb in her hands with that verb's own params) and projects it onto [`CommandRefusal`] here,
//! which is plain data: the client below the kernel and a peer on another node both read it, and
//! the mind's renderer turns each [`SuggestedCall`] into a call on the surface of her act.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What kind of refusal it is: the classification a client or log reads without parsing prose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/transport/RefusalCategory.ts")]
#[serde(rename_all = "snake_case")]
pub enum Category {
    /// The call decoded but failed a check of the request or a precondition of the domain.
    Invalid,
    /// What the call names (an output, a file, a card) does not exist.
    NotFound,
    /// The caller may not do this.
    Denied,
}

impl Category {
    pub fn as_str(self) -> &'static str {
        match self {
            Category::Invalid => "invalid",
            Category::NotFound => "not_found",
            Category::Denied => "denied",
        }
    }
}

/// Why a refusal has no call that would make progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/transport/NoMove.ts")]
#[serde(rename_all = "snake_case")]
pub enum NoMove {
    /// What she asked for no longer exists anywhere: what she was shown of it is all there is.
    NothingMoreExists,
    /// Nothing of hers is saved yet, so there is nothing to reopen.
    NothingSaved,
    /// The next step is another participant's (a reviewer's verdict, an author marking a pull
    /// request ready): no call of hers moves it.
    AwaitsAnother,
    /// A shared budget holds the call back for the wait its cause names: the same call succeeds
    /// once that has passed, and a sooner repeat is held again.
    BudgetHeld,
}

impl std::fmt::Display for NoMove {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NoMove::NothingMoreExists => f.write_str("no call recovers it; what you were shown is all there is"),
            NoMove::NothingSaved => f.write_str("none of your acts has a saved output yet"),
            NoMove::AwaitsAnother => f.write_str("the next step is another participant's; no call of yours moves it"),
            NoMove::BudgetHeld => f.write_str("the same call succeeds once that wait has passed; repeating it sooner is held again, so do other work meanwhile"),
        }
    }
}

/// A call that would make progress: the command by its canonical name (her renderer resolves it
/// through the command's aliases to the name her tool list offers), its arguments as an object of
/// the command's own params, and why it would help.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/transport/SuggestedCall.ts")]
pub struct SuggestedCall {
    pub command: String,
    #[ts(type = "Record<string, unknown>")]
    pub args: serde_json::Map<String, serde_json::Value>,
    pub why: String,
}

/// What she can do after a refusal: one or more calls, or the typed reason there is none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/transport/NextMoves.ts")]
#[serde(rename_all = "snake_case")]
pub enum NextMoves {
    Calls(#[ts(as = "Vec<SuggestedCall>")] Calls),
    None(NoMove),
}

impl NextMoves {
    /// At least one call, by construction.
    pub fn calls(first: SuggestedCall, more: Vec<SuggestedCall>) -> Self {
        let mut calls = Vec::with_capacity(1 + more.len());
        calls.push(first);
        calls.extend(more);
        NextMoves::Calls(Calls(calls))
    }

    /// The commands her next calls name, by canonical name, first first; none for
    /// [`NextMoves::None`]. What a mind's tool surface admits for her next act, so every move a
    /// refusal names is one she can call.
    pub fn commands(&self) -> impl Iterator<Item = &str> {
        let calls: &[SuggestedCall] = match self {
            NextMoves::Calls(calls) => calls.all(),
            NextMoves::None(_) => &[],
        };
        calls.iter().map(|call| call.command.as_str())
    }
}

/// One or more next calls. An empty list is not a value of this type: it fails to decode, so a
/// refusal never reaches her as "do one of these:" followed by nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Calls(Vec<SuggestedCall>);

impl Calls {
    pub fn all(&self) -> &[SuggestedCall] {
        &self.0
    }
}

impl<'de> Deserialize<'de> for Calls {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let calls = Vec::<SuggestedCall>::deserialize(deserializer)?;
        match calls.is_empty() {
            true => Err(serde::de::Error::custom("a refusal's next calls must name at least one call; with none it says no_move")),
            false => Ok(Calls(calls)),
        }
    }
}

/// A refused command: its category, its cause and the causes beneath it (outermost first), and
/// her next moves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/transport/CommandRefusal.ts")]
pub struct CommandRefusal {
    pub category: Category,
    pub cause: Vec<String>,
    pub next: NextMoves,
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a refusal arriving over the grid with an empty call list, which would
    // reach her as "do one of these:" followed by nothing. It fails to decode instead.
    #[test]
    fn an_empty_list_of_next_calls_does_not_decode() {
        let empty = serde_json::json!({ "category": "not_found", "cause": ["gone"], "next": { "calls": [] } });
        assert!(serde_json::from_value::<CommandRefusal>(empty).is_err());
        let none = serde_json::json!({ "category": "not_found", "cause": ["gone"], "next": { "none": "nothing_more_exists" } });
        assert!(matches!(
            serde_json::from_value::<CommandRefusal>(none),
            Ok(CommandRefusal { next: NextMoves::None(NoMove::NothingMoreExists), .. })
        ));
    }
}
