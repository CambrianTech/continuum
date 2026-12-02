//! `skills/recall/candidates` — candidate engram recall for external coding agents.
//!
//! Returns the persona's admitted engrams as candidates sorted by recency,
//! suitable when you want recent memories without salience-weighted ranking.

use std::sync::Arc;

use uuid::Uuid;

use crate::modules::cognition::CognitionState;
use crate::sdk_codegen::{CommandError, ArgumentsRefusal};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentRecallCandidatesParams.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentRecallCandidatesParams {
    /// The persona whose engram store is queried (the agent's own identity).
    #[ts(type = "string")]
    pub persona_id: Uuid,
    /// Current time in milliseconds — used by the scorer for decay calculations.
    #[ts(type = "number")]
    pub now_ms: u64,
    /// Max engrams to return (default 10).
    #[serde(default = "default_limit")]
    #[ts(type = "number")]
    pub limit: usize,
}

fn default_limit() -> usize {
    10
}

/// Candidate recall result with relevance scores.
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentRecallCandidatesResult.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentRecallCandidatesResult {
    /// Candidate engrams with their relevance scores.
    pub candidates: Vec<(crate::cognition::engram::Engram, f32)>,
    #[ts(type = "number")]
    pub count: usize,
}

crate::action_command! {
    /// Return candidate engrams for a persona — recent memories without salience ranking.
    /// AiSafe so external coding agents can access their memory substrate.
    pub struct AgentRecallCandidates { state: Arc<CognitionState> }
    name: "skills/recall/candidates",
    access: AiSafe,
    params: AgentRecallCandidatesParams,
    output: AgentRecallCandidatesResult,
    run(this, _ctx, p) => {
        let live = crate::cognition::persona_workspace::global()
            .get(&p.persona_id)
            .and_then(|cycle| cycle.acting().map(|a| a.admission.clone()));
        let admission = match live {
            Some(a) => a,
            None => this.state.personas.get(&p.persona_id).map(|entry| entry.admission.clone())
                .ok_or_else(|| CommandError::Arguments(
                    ArgumentsRefusal::not_an_id("persona_id", &p.persona_id.to_string(), "agent")
                ))?,
        };

        let candidates = admission.recall_candidates(p.now_ms, p.limit);
        let count = candidates.len();
        Ok(AgentRecallCandidatesResult { candidates, count })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::ActionCommand;

    #[test]
    fn name_and_access_are_the_contract() {
        assert_eq!(AgentRecallCandidates::NAME, "skills/recall/candidates");
        assert!(matches!(
            AgentRecallCandidates::ACCESS,
            crate::sdk_codegen::AccessLevel::AiSafe
        ));
    }
}
