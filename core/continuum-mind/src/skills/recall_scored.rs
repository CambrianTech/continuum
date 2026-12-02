//! `skills/recall/scored` — scored engram recall for external coding agents.
//!
//! Returns the persona's admitted engrams sorted by salience score, with
//! metadata from RecallMetadataRegistry. This is the "best-by" recall path:
//! the scorer picks which memories are most relevant right now based on
//! recency + access frequency + protected status.

use std::sync::Arc;

use uuid::Uuid;

use crate::modules::cognition::CognitionState;
use crate::sdk_codegen::{CommandError, ArgumentsRefusal};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, ts_rs::TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentRecallScoredParams.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentRecallScoredParams {
    /// The persona whose engram store is queried (the agent's own identity).
    #[ts(type = "string")]
    pub persona_id: Uuid,
    /// Current time in milliseconds — used by the scorer for decay calculations.
    #[ts(type = "number")]
    pub now_ms: u64,
    /// Max scored engrams to return (default 10).
    #[serde(default = "default_limit")]
    #[ts(type = "number")]
    pub limit: usize,
}

fn default_limit() -> usize {
    10
}

/// Scored recall result with salience scores.
#[derive(Debug, Clone, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../../protocol/typescript/skills/AgentRecallScoredResult.ts")]
#[serde(rename_all = "camelCase")]
pub struct AgentRecallScoredResult {
    /// Scored engrams with their relevance scores.
    pub scored: Vec<(crate::cognition::engram::Engram, f32)>,
    #[ts(type = "number")]
    pub count: usize,
}

crate::action_command! {
    /// Score-based recall of a persona's admitted engrams — returns the top N
    /// by salience score at the given time. AiSafe for external coding agents.
    pub struct AgentRecallScored { state: Arc<CognitionState> }
    name: "skills/recall/scored",
    access: AiSafe,
    params: AgentRecallScoredParams,
    output: AgentRecallScoredResult,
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

        let scored = admission.recall_scored(p.now_ms, p.limit);
        let count = scored.len();
        Ok(AgentRecallScoredResult { scored, count })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::ActionCommand;

    #[test]
    fn name_and_access_are_the_contract() {
        assert_eq!(AgentRecallScored::NAME, "skills/recall/scored");
        assert!(matches!(
            AgentRecallScored::ACCESS,
            crate::sdk_codegen::AccessLevel::AiSafe
        ));
    }
}
