use super::*;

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
    /// Optional base_commit override. Defaults to the benchmark dataset's base commit.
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
            Some(ws) => std::path::PathBuf::from(&ws),
            None => std::env::current_dir().map_err(|e| {
                CommandError::Internal(format!("failed to get CWD: {e}"))
            })?,
        };

        // Capture git diff.
        let diff_output = std::process::Command::new("git")
            .args(["diff", "--no-color", "HEAD"])
            .current_dir(&ws)
            .output()
            .map_err(|e| CommandError::Internal(format!("failed to run git diff: {e}")))?;

        if !diff_output.status.success() {
            return Err(CommandError::Internal(
                format!("git diff failed: {}", String::from_utf8_lossy(&diff_output.stderr))
            ));
        }

        let patch = String::from_utf8_lossy(&diff_output.stdout).to_string();

        // Count files changed.
        let files_changed = if patch.is_empty() { 0 } else {
            patch.matches("diff --git").max(1).unwrap_or(1) as u32
        };

        // Resolve base commit from git.
        let base_commit_output = std::process::Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&ws)
            .output()
            .map_err(|e| CommandError::Internal(format!("failed to get HEAD: {e}")))?;

        let base_commit = String::from_utf8_lossy(&base_commit_output.stdout).trim().to_string();

        Ok(SettleArtifactResult {
            card_id: p.card_id,
            patch,
            patch_bytes: diff_output.stdout.len(),
            files_changed,
            base_commit,
        })
    }
}

crate::register_stateless_command!(BenchmarkSettle);
