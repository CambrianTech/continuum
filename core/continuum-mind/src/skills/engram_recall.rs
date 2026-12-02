//! `skills/engram/recall` — agent-facing engram recall for coding agents.
//!
//! Wraps the persona's admitted-engram store (typed, dep-holding) with `AccessLevel::AiSafe`,
//! giving external coding agents (Claude Code, Codex) direct access to their persistent memory
//! substrate. This solves session amnesia: an agent can recall its own prior memories across
//! tool invocations and sessions.
//!
//! Four recall modes mirror the persona command but are simplified for programmatic use by agents:
//!   - `recent` (default) + `limit` → newest-first N engrams
//!   - `by_id` + `id` → exact lookup by uuid
//!   - `by_keyword` + `keyword` + `limit` → case-insensitive substring match
//!   - `by_origin` + `origin` + `limit` → filter by origin (chat|airc|tool|self_reflection)

use std::sync::Arc;

use uuid::Uuid;

use crate::modules::cognition::CognitionState;
use crate::sdk_codegen::{CommandError, ArgumentsRefusal, FieldProblem};

fn default_kind() -> String {
    "recent".to_string()
}

fn default_limit() -> usize {
    10
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentEngramRecallParams.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentEngramRecallParams {
    /// The persona whose engram store is queried (the agent's own identity).
    #[ts(type = "string")]
    pub persona_id: Uuid,
    /// Recall mode: `recent` | `by_id` | `by_keyword` | `by_origin` (default `recent`).
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Max engrams to return (ignored by `by_id`; default 10).
    #[serde(default = "default_limit")]
    #[ts(type = "number")]
    pub limit: usize,
    /// Exact engram id — required when `kind = by_id`.
    #[serde(default)]
    #[ts(optional, type = "string")]
    pub id: Option<Uuid>,
    /// Substring to match — required when `kind = by_keyword`.
    #[serde(default)]
    #[ts(optional)]
    pub keyword: Option<String>,
    /// Origin filter (`chat` | `airc` | `tool` | `self_reflection`) — required when `kind = by_origin`.
    #[serde(default)]
    #[ts(optional)]
    pub origin: Option<String>,
}

/// The recalled engrams and their count.
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentEngramRecallResult.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentEngramRecallResult {
    pub engrams: Vec<crate::cognition::engram::Engram>,
    #[ts(type = "number")]
    pub count: usize,
}

crate::action_command! {
    /// Recall a persona's admitted-engram store by recency, id, keyword, or origin.
    /// AiSafe — callable by external coding agents for their persistent memory.
    pub struct AgentEngramRecall { state: Arc<CognitionState> }
    name: "skills/engram/recall",
    access: AiSafe,
    params: AgentEngramRecallParams,
    output: AgentEngramRecallResult,
    run(this, _ctx, p) => {
        // Resolve the persona's cognition state — same dual-path as recall_engrams.
        let live = crate::cognition::persona_workspace::global()
            .get(&p.persona_id)
            .and_then(|cycle| cycle.acting().map(|a| a.admission.clone()));
        let admission = match live {
            Some(a) => a,
            None => this.state.personas.get(&p.persona_id).map(|persona| persona.admission.clone())
                .ok_or_else(|| CommandError::Arguments(
                    ArgumentsRefusal::not_an_id("persona_id", &p.persona_id.to_string(), "agent")
                ))?,
        };

        let engrams = match p.kind.as_str() {
            "recent" => admission.recall_recent(p.limit),
            "by_id" => {
                let id = p.id.ok_or_else(|| CommandError::Arguments(
                    ArgumentsRefusal::field("id", FieldProblem::Missing { sent: None, sent_as: None })
                ))?;
                admission.recall_by_id(id).into_iter().collect()
            }
            "by_keyword" => {
                let keyword = p.keyword.as_deref().ok_or_else(|| CommandError::Arguments(
                    ArgumentsRefusal::field("keyword", FieldProblem::Missing { sent: None, sent_as: None })
                ))?;
                admission.recall_by_keyword(keyword, p.limit)
            }
            "by_origin" => {
                let origin_str = p.origin.as_deref().ok_or_else(|| CommandError::Arguments(
                    ArgumentsRefusal::field("origin", FieldProblem::Missing { sent: None, sent_as: None })
                ))?;
                use crate::cognition::admission_state::EngramOriginKind;
                let origin_kind = match origin_str {
                    "chat" => EngramOriginKind::Chat,
                    "airc" => EngramOriginKind::Airc,
                    "tool" => EngramOriginKind::Tool,
                    "self_reflection" => EngramOriginKind::SelfReflection,
                    "agent" => EngramOriginKind::Agent,
                    other => {
                        return Err(CommandError::Arguments(
                            ArgumentsRefusal::field("origin", FieldProblem::UnknownVariant {
                                variant: other.to_string(),
                                expected: &["chat", "airc", "tool", "self_reflection", "agent"],
                            })
                        ))
                    }
                };
                admission.recall_by_origin_kind(origin_kind, p.limit)
            }
            other => {
                return Err(CommandError::Arguments(
                    ArgumentsRefusal::field("kind", FieldProblem::UnknownVariant {
                        variant: other.to_string(),
                        expected: &["recent", "by_id", "by_keyword", "by_origin"],
                    })
                ))
            }
        };

        let count = engrams.len();
        Ok(AgentEngramRecallResult { engrams, count })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::ActionCommand;

    #[test]
    fn name_and_access_are_the_contract() {
        assert_eq!(AgentEngramRecall::NAME, "skills/engram/recall");
        assert!(matches!(
            AgentEngramRecall::ACCESS,
            crate::sdk_codegen::AccessLevel::AiSafe
        ));
    }
}
