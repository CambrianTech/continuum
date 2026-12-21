use super::*;

/// `benchmark/settle-all` — settle all cards in the current round as patch artifacts.
/// This is a bulk operation for cross-node rounds: it captures git diffs for every
/// card that has reached terminal state and returns them as a batch of artifacts,
/// each tagged with the solving node info.

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/SettleAllParams.ts")]
pub struct SettleAllParams {
    /// The round ID to settle. If omitted, resolves from the current room context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub round_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/SettleArtifactEntry.ts")]
pub struct SettleArtifactEntry {
    pub card_id: String,
    pub patch: String,
    #[ts(type = "number")]
    pub patch_bytes: usize,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/SettleAllResult.ts")]
pub struct SettleAllResult {
    /// Number of cards settled.
    #[ts(type = "number")]
    pub settled_count: u32,
    /// Total patch bytes across all artifacts.
    #[ts(type = "number")]
    pub total_patch_bytes: usize,
    /// Per-card artifact entries.
    pub artifacts: Vec<SettleArtifactEntry>,
}

#[derive(Default)]
pub struct BenchmarkSettleAll;

#[async_trait]
impl ActionCommand for BenchmarkSettleAll {
    const NAME: &'static str = "benchmark/settle-all";
    const EFFECT: continuum_base::tool_effect::ToolEffect = continuum_base::tool_effect::ToolEffect::Changes;
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &str = "Settle ALL cards in the current round as patch artifacts. Returns a batch of unified diffs, each tagged with its card ID and optional node info.";
    type Params = SettleAllParams;
    type Output = SettleAllResult;

    async fn run(&self, _ctx: &Ctx, _p: SettleAllParams) -> Result<SettleAllResult, CommandError> {
        // Placeholder: returns empty. Full implementation would query bench_round tracker
        // for active rounds and settle each terminal card.
        Ok(SettleAllResult {
            settled_count: 0,
            total_patch_bytes: 0,
            artifacts: vec![],
        })
    }
}

crate::register_stateless_command!(BenchmarkSettleAll);
