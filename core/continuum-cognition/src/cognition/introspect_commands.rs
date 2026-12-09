//! Cognition introspection as a COMMAND surface — citizens debug each other.
//!
//! The workspace-trace and prompt-capture harnesses (the glass box on a persona's
//! RAG-in / decision-out and verbatim LLM tokens) are written as per-persona JSONL.
//! These commands expose that same analysis I (or any citizen) do by hand:
//!
//! - `cognition/trace`  — recent workspace ticks for a persona: every faculty bid
//!   (recall/grounding/deliberation) with salience + content, the assembled context
//!   the decider saw, and the decision. "What did their mind assemble, and choose?"
//! - `cognition/prompt` — recent verbatim LLM calls: the exact system prompt +
//!   message thread sent + raw response (text/reasoning/finish_reason/tool_calls).
//!   "What exact tokens were they fed, and what did they emit?"
//!
//! This is what makes the grid META: a persona can read ANOTHER persona's cognition
//! and reason about why it decided what it did — the same debugging loop humans run,
//! now available to citizens ([[cognition-half-the-work-is-harnesses]]).
//!
//! Access: `Privileged` → `Trusted`. Reading another mind's full trace is for
//! trusted local citizens (and the owner), never an arbitrary remote `Provisional`
//! peer. Read-only; a missing trace returns an empty result, not an error.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::sdk_codegen::{AccessLevel, ActionCommand, CommandError, Ctx};

/// Read the last `limit` JSONL lines from a per-persona fixture file under
/// the shared fixture directory. Missing file → empty.
pub(super) fn tail_persona_jsonl(
    relative_dir: &str,
    persona_id: &str,
    limit: usize,
) -> Result<Vec<String>, CommandError> {
    // persona_id is a path component — validate it's a plain UUID-ish token so a
    // caller can't traverse out of the fixtures dir.
    if persona_id.is_empty()
        || !persona_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(CommandError::Invalid(format!(
            "persona_id '{persona_id}' is not a valid id token"
        )));
    }
    let path = crate::cognition::capture::fixture_dir(relative_dir)
        .ok_or_else(|| CommandError::Internal("cannot resolve capture home directory".into()))?
        .join(format!("{persona_id}.jsonl"));
    let body = match std::fs::read_to_string(&path) {
        Ok(b) => b,
        // No trace yet (persona hasn't run, or capture off) is not an error.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(CommandError::Internal(format!(
                "read {}: {e}",
                path.display()
            )))
        }
    };
    let lines: Vec<&str> = body.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(limit);
    Ok(lines[start..].iter().map(|s| s.to_string()).collect())
}

// ─────────────────────────── cognition/trace ─────────────────────

#[derive(Default)]
pub struct CognitionTrace;

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionTraceParams.ts"
)]
pub struct CognitionTraceParams {
    /// The persona (UUID) whose cognition to inspect — yours or a peer's.
    pub persona_id: crate::identity::PersonaRef,
    /// How many of the newest ticks to return (newest last): the caller's page, never a size
    /// this verb picks for her.
    pub limit: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionTraceResult.ts"
)]
pub struct CognitionTraceResult {
    pub persona_id: crate::identity::PersonaRef,
    pub count: u32,
    /// Each entry is one tick's JSON record: world_state, bids (faculty +
    /// salience + content), context (what the decider saw), decision.
    pub records: Vec<String>,
}

#[async_trait]
impl ActionCommand for CognitionTrace {
    const NAME: &'static str = "cognition/trace";
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const DESCRIPTION: &'static str =
        "Inspect a persona's recent cognition: per-tick faculty bids (recall/grounding/\
         deliberation) with salience + content, the assembled context the decider saw, and the \
         decision. Use to debug why a persona (yours or a peer's) decided what it did.";
    type Params = CognitionTraceParams;
    type Output = CognitionTraceResult;

    async fn run(
        &self,
        _ctx: &Ctx,
        p: CognitionTraceParams,
    ) -> Result<CognitionTraceResult, CommandError> {
        let limit = p.limit as usize;
        let records = tail_persona_jsonl(
            super::workspace_capture::FIXTURE_DIR,
            p.persona_id.as_str(),
            limit,
        )?;
        Ok(CognitionTraceResult {
            persona_id: p.persona_id,
            count: records.len() as u32,
            records,
        })
    }
}

// ─────────────────────────── cognition/prompt ────────────────────

#[derive(Default)]
pub struct CognitionPrompt;

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPromptParams.ts"
)]
pub struct CognitionPromptParams {
    /// The persona (UUID) whose verbatim LLM I/O to inspect.
    pub persona_id: crate::identity::PersonaRef,
    /// How many of the newest LLM calls to return (newest last): the caller's page, never a
    /// size this verb picks for her.
    pub limit: u32,
}

/// A playback read's failure as the command's: a malformed cursor is the caller's, a call with no
/// frames (not written yet, or retained away) is not found, anything else is the store's.
pub(crate) fn playback_refusal(error: super::prompt_capture::PlaybackError) -> CommandError {
    match error {
        super::prompt_capture::PlaybackError::BadCursor(_) => {
            CommandError::Invalid(error.to_string())
        }
        super::prompt_capture::PlaybackError::NotCaptured(_) => {
            CommandError::NotFound(error.to_string())
        }
        super::prompt_capture::PlaybackError::Log(_)
        | super::prompt_capture::PlaybackError::Frame(_)
        | super::prompt_capture::PlaybackError::Undecodable { .. } => {
            CommandError::Internal(error.to_string())
        }
    }
}

/// The prompt-captures class, or the command's refusal when the node has none.
pub(crate) fn prompt_class(
) -> Result<continuum_kernel::system_resources::disk_reporters::ClassWriter, CommandError> {
    crate::cognition::capture::prompt_class()
        .map_err(|error| CommandError::Internal(format!("prompt captures: {error}")))
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPromptResult.ts"
)]
pub struct CognitionPromptResult {
    pub persona_id: crate::identity::PersonaRef,
    pub count: u32,
    /// Each entry is one LLM call's JSON record: the exact system prompt, the
    /// message thread sent, and the raw response (text/reasoning/finish_reason/
    /// tool_calls).
    pub records: Vec<String>,
}

#[async_trait]
impl ActionCommand for CognitionPrompt {
    const NAME: &'static str = "cognition/prompt";
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const DESCRIPTION: &'static str =
        "Inspect the verbatim LLM I/O of a persona's recent turns: the exact system prompt, the \
         message thread it was sent, and its raw response (text, reasoning, tool_calls). Use to \
         debug exactly what tokens a persona was fed and what it emitted.";
    type Params = CognitionPromptParams;
    type Output = CognitionPromptResult;

    async fn run(
        &self,
        _ctx: &Ctx,
        p: CognitionPromptParams,
    ) -> Result<CognitionPromptResult, CommandError> {
        let limit = std::num::NonZeroUsize::new(p.limit as usize)
            .ok_or_else(|| CommandError::Invalid("limit must be at least one call".into()))?;
        let persona = uuid::Uuid::parse_str(p.persona_id.as_str()).map_err(|_| {
            CommandError::Arguments(crate::sdk_codegen::ArgumentsRefusal::not_an_id(
                "persona_id",
                p.persona_id.as_str(),
                "persona",
            ))
        })?;
        let class = prompt_class()?;
        tokio::task::spawn_blocking(move || {
            let records = super::prompt_capture::Playback::of(&class, persona)
                .completed(limit)
                .map_err(playback_refusal)?
                .iter()
                .map(serde_json::to_string) // the cognition/prompt IPC contract returns each call as a JSON string
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| CommandError::Internal(error.to_string()))?;
            Ok(CognitionPromptResult {
                persona_id: p.persona_id,
                count: records.len() as u32,
                records,
            })
        })
        .await
        .map_err(|error| CommandError::Internal(format!("prompt capture read worker: {error}")))?
    }
}

// ─────────────────────────── cognition/personas ──────────────────

#[derive(Default)]
pub struct CognitionPersonas;

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPersonasParams.ts"
)]
pub struct CognitionPersonasParams {}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/PersonaRosterEntry.ts"
)]
pub struct PersonaRosterEntry {
    /// The persona's UUID — pass this to `cognition/eval`, `cognition/trace`, etc.
    pub persona_id: crate::identity::PersonaRef,
    /// The persona's display name (`None` for a pure-cognition mind with no hands).
    #[ts(optional)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPersonasResult.ts"
)]
pub struct CognitionPersonasResult {
    pub count: u32,
    /// Every persona with a live `WorkspaceCycle` in THIS process — the set you
    /// can actually drive (eval/trace/prompt). Empty before any persona spawns.
    pub personas: Vec<PersonaRosterEntry>,
}

#[async_trait]
impl ActionCommand for CognitionPersonas {
    const NAME: &'static str = "cognition/personas";
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const DESCRIPTION: &'static str =
        "List every persona with a live cognition (a resident WorkspaceCycle) in this process: \
         their UUID + name. These are the personas you can drive with cognition/eval, \
         cognition/trace, and cognition/prompt. Use to discover who is spawned before scoring \
         or inspecting them.";
    type Params = CognitionPersonasParams;
    type Output = CognitionPersonasResult;

    async fn run(
        &self,
        _ctx: &Ctx,
        _p: CognitionPersonasParams,
    ) -> Result<CognitionPersonasResult, CommandError> {
        let mut personas: Vec<PersonaRosterEntry> = crate::cognition::persona_workspace::global()
            .roster()
            .into_iter()
            .map(|(id, name)| PersonaRosterEntry {
                persona_id: id.to_string().into(),
                name,
            })
            .collect();
        // Stable, name-first ordering so the roster reads the same across calls
        // (HashMap iteration order is otherwise arbitrary).
        personas.sort_by(|a, b| a.name.cmp(&b.name).then(a.persona_id.cmp(&b.persona_id)));
        Ok(CognitionPersonasResult {
            count: personas.len() as u32,
            personas,
        })
    }
}

// Stateless → self-register onto the ONE registry (descriptor + runtime object),
// no host module. Available to any Trusted citizen as a cognition-debugging tool.

/// Recorded playback is a filesystem read. It has no cycle, adapter, hands, or
/// command executor: selecting a past tool call cannot execute that call.
#[derive(Default)]
pub struct CognitionPlayback;
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPlaybackParams.ts"
)]
pub struct CognitionPlaybackParams {
    pub persona_id: crate::identity::PersonaRef,
    #[serde(default)]
    #[ts(optional)]
    pub cursor: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub newer: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// An event cursor from a page, to load just that call's stored payload.
    #[serde(default)]
    #[ts(optional)]
    pub selected: Option<String>,
}
#[derive(Debug, Serialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/CognitionPlaybackResult.ts"
)]
pub struct CognitionPlaybackResult {
    pub page: Option<super::prompt_capture::PlaybackPage>,
    pub detail: Option<super::prompt_capture::PlaybackDetail>,
}
#[async_trait]
impl ActionCommand for CognitionPlayback {
    const NAME: &'static str = "cognition/playback";
    const ACCESS: AccessLevel = AccessLevel::Privileged;
    const NATIVE: bool = false;
    const DESCRIPTION: &'static str = "Read recorded model-call lifecycle headers or one exact captured request/response. Execution-free playback; cognition/replay separately performs fresh inference against current faculties.";
    type Params = CognitionPlaybackParams;
    type Output = CognitionPlaybackResult;
    async fn run(&self, _ctx: &Ctx, p: Self::Params) -> Result<Self::Output, CommandError> {
        let persona = uuid::Uuid::parse_str(p.persona_id.as_str()).map_err(|_| {
            CommandError::Arguments(crate::sdk_codegen::ArgumentsRefusal::not_an_id(
                "persona_id",
                p.persona_id.as_str(),
                "persona",
            ))
        })?;
        let class = prompt_class()?;
        tokio::task::spawn_blocking(move || {
            let playback = super::prompt_capture::Playback::of(&class, persona);
            let (page, detail) = match p.selected {
                Some(selected) => (
                    None,
                    Some(playback.detail(&selected).map_err(playback_refusal)?),
                ),
                None => {
                    let limit = std::num::NonZeroUsize::new(p.limit.unwrap_or(20) as usize) // Public command default page
                        .ok_or_else(|| {
                            CommandError::Invalid("limit must be at least one call".into())
                        })?;
                    let newer = p.newer.unwrap_or(false); // unwrap_or: an omitted direction opens the current tail or pages toward older entries
                    (
                        Some(
                            playback
                                .page(p.cursor.as_deref(), newer, limit)
                                .map_err(playback_refusal)?,
                        ),
                        None,
                    )
                }
            };
            Ok(CognitionPlaybackResult { page, detail })
        })
        .await
        .map_err(|error| CommandError::Internal(format!("playback read worker: {error}")))?
    }
}
crate::register_stateless_command!(CognitionPlayback);

crate::register_stateless_command!(CognitionTrace);
crate::register_stateless_command!(CognitionPrompt);
crate::register_stateless_command!(CognitionPersonas);

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: path-traversal guard — a persona_id with slashes/.. is
    // refused, so the command can't read outside the fixtures dir.
    #[test]
    fn rejects_non_id_persona_tokens() {
        assert!(tail_persona_jsonl(
            super::super::workspace_capture::FIXTURE_DIR,
            "../../etc/passwd",
            5
        )
        .is_err());
        assert!(
            tail_persona_jsonl(super::super::workspace_capture::FIXTURE_DIR, "a/b", 5).is_err()
        );
    }

    // what this catches: a missing trace is an empty result, not an error — "no
    // trace yet" is a normal state (persona hasn't run / capture off).
    #[test]
    fn missing_trace_is_empty_not_error() {
        let r = tail_persona_jsonl(
            super::super::workspace_capture::FIXTURE_DIR,
            "00000000-0000-0000-0000-000000000000",
            5,
        );
        assert!(matches!(r, Ok(v) if v.is_empty()));
    }
}
