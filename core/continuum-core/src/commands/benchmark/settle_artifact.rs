use super::*;
use crate::sdk_codegen::{Category, NextMoves, NoMove, Refusal, RefusalCause};

/// Settle a card's solution as an artifact (diff patch) that can be graded on another node.
/// This implements the "patch-then-drop" shape: when a card is solved on one node,
/// the diff becomes a standalone deliverable that other nodes can grade without
/// having the solver's checkout.

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/SettleArtifactParams.ts")]
pub struct SettleArtifactParams {
    /// The card ID (full UUID or short id) whose solution to settle.
    pub card_id: String,
    /// The workspace path containing the solver's work. If omitted, resolves from
    /// the current citizen's peer directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workspace: Option<String>,
    /// Optional ref (any git resolves) the patch is taken against; defaults to workspace HEAD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_commit: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/SettleArtifactResult.ts")]
pub struct SettleArtifactResult {
    /// The card ID that was settled.
    pub card_id: String,
    /// The unified diff of the solver's changes (the artifact).
    pub patch: String,
    /// Byte size of the patch.
    #[ts(type = "number")]
    pub patch_bytes: usize,
    /// Number of files changed in the diff.
    #[ts(type = "number")]
    pub files_changed: u32,
    /// The base commit the patch was computed against.
    pub base_commit: String,
}

/// Why a card's solution could not be settled: typed causes carrying their facts, with the
/// words rendered by `Display` — never text formatted into a String error the caller cannot
/// match on. Each variant names what failed and what the outcome route reported.
#[derive(Debug, thiserror::Error)]
pub(crate) enum SettleRefusal {
    #[error("the workspace directory could not be read")]
    WorkspaceUnreadable(#[from] std::io::Error),
    #[error("`git diff HEAD` in the solver's workspace produced no patch ({outcome})")]
    DiffFailed { outcome: &'static str },
    #[error("the solver's workspace has no resolvable HEAD to base a patch on ({outcome})")]
    HeadUnresolvable { outcome: &'static str },
}

impl RefusalCause for SettleRefusal {
    fn category(&self) -> Category {
        // A domain precondition failed on the named checkout, not a verdict about her rights.
        Category::Invalid
    }
}

/// The refusal as every caller reads it: the typed cause plus whose move is next. In a team
/// round the workspace being settled belongs to the solver, so repairing it — or the node's
/// directory — is another participant's step; no call of hers moves it.
fn refused(cause: SettleRefusal) -> CommandError {
    CommandError::Refused(std::sync::Arc::new(Refusal::new(
        cause,
        NextMoves::None(NoMove::AwaitsAnother),
    )))
}

/// `benchmark/settle` — capture a card's solution as a patch artifact for cross-node grading.
#[derive(Default)]
pub struct BenchmarkSettle;

#[async_trait]
impl ActionCommand for BenchmarkSettle {
    const NAME: &'static str = "benchmark/settle";
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &str = "Capture a card's solution as a patch artifact. Runs git diff --no-color against the solver's workspace (or current directory) and returns a unified diff that can be graded on any node without needing the solver checkout.";
    type Params = SettleArtifactParams;
    type Output = SettleArtifactResult;

    async fn run(&self, _ctx: &Ctx, p: SettleArtifactParams) -> Result<SettleArtifactResult, CommandError> {
        // Resolve workspace path.
        let ws = match p.workspace {
            Some(ws) => ws,
            None => std::env::current_dir()
                .map_err(|e| refused(SettleRefusal::WorkspaceUnreadable(e)))?
                .display()
                .to_string(),
        };

        // The caller's base override when given (any ref git resolves), else workspace HEAD.
        let base = p.base_commit.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let base_ref = base.unwrap_or("HEAD"); // unwrap_or: "HEAD" is exactly what this command diffed against before base_commit existed; git refuses an unresolvable ref through DiffFailed below, so no unknown is laundered into a value.

        // Capture git diff through the bounded route: a safety deadline, not a prediction of
        // git latency. A workspace that is unreadable or not a checkout refuses with its
        // typed outcome instead of a formatted String.
        let probed = crate::system_resources::bounded_command::probe(
            "git",
            &["-C", ws.as_str(), "diff", "--no-color", base_ref],
            std::time::Duration::from_secs(10),
        );
        let patch = match probed.stdout_if_ok() {
            Some(patch) => patch.to_string(),
            None => return Err(refused(SettleRefusal::DiffFailed { outcome: probed.outcome() })),
        };

        // Count files changed.
        let files_changed = if patch.is_empty() { 0 } else {
            patch.matches("diff --git").count().max(1) as u32
        };

        // Report the base the patch was actually taken against: the caller's ref when one
        // was given, otherwise workspace HEAD resolved through git (same bounded route).
        let base_commit = match base {
            Some(b) => b.to_string(),
            None => {
                let head = crate::system_resources::bounded_command::probe(
                    "git",
                    &["-C", ws.as_str(), "rev-parse", "HEAD"],
                    std::time::Duration::from_secs(10),
                );
                match head.stdout_if_ok() {
                    Some(commit) => commit.trim().to_string(),
                    None => return Err(refused(SettleRefusal::HeadUnresolvable { outcome: head.outcome() })),
                }
            }
        };

        Ok(SettleArtifactResult {
            card_id: p.card_id,
            patch_bytes: patch.len(),
            files_changed,
            base_commit,
            patch,
        })
    }
}

crate::register_stateless_command!(BenchmarkSettle);