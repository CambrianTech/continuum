//! `skills` — agent-facing skill commands for external coding agents (Claude Code, Codex).
//!
//! These expose persona cognition primitives with `AccessLevel::AiSafe`, giving external
//! coding agents first-class access to engram memory, work board operations, identity, and
//! recall queries. Each skill wraps an existing internal capability but is marked AiSafe so
//! the ACL allows invocation by autonomous AI callers on the grid.
//!
//! Skills are registered via `command_objects()` which returns Vec<Arc<dyn DynCommand>>;
//! these are wired into the command registry alongside persona-facing commands.

pub mod engram_recall;
pub mod recall_candidates;
pub mod recall_scored;
use std::sync::Arc;

use crate::modules::cognition::CognitionState;
use crate::sdk_codegen::DynCommand;
pub fn command_objects(state: Arc<CognitionState>) -> Vec<Arc<dyn DynCommand>> {
    vec![
        Arc::new(engram_recall::AgentEngramRecall { state: state.clone() }),
        Arc::new(recall_candidates::AgentRecallCandidates { state: state.clone() }),
        Arc::new(recall_scored::AgentRecallScored { state }),
    ]
}
