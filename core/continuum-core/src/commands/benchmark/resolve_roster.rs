use super::*;

/// Resolve the live roster for benchmark dispatch: which citizens/nodes are available
/// across the grid. This is the `benchmark/dispatch` entry point — it queries the
/// node's live registry for resident citizens and returns their peer IDs, names,
/// and the nodes they're running on.

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/RosterMember.ts")]
pub struct RosterMember {
    /// The citizen's peer ID (full UUID).
    pub peer_id: String,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    /// The node this citizen runs on — empty string for local-only citizens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub node: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/ResolveRosterParams.ts")]
pub struct ResolveRosterParams {
    /// Filter by citizen display name prefix. Empty = no filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/benchmark/ResolveRosterResult.ts")]
pub struct ResolveRosterResult {
    /// The roster of available citizens.
    pub roster: Vec<RosterMember>,
}

/// `benchmark/resolve-roster` — resolve which citizens are available for benchmark dispatch.
#[derive(Default)]
pub struct BenchmarkResolveRoster;

#[async_trait]
impl ActionCommand for BenchmarkResolveRoster {
    const NAME: &'static str = "benchmark/resolve-roster";
    const EFFECT: continuum_base::tool_effect::ToolEffect = continuum_base::tool_effect::ToolEffect::Changes;
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &str = "Resolve the live roster for benchmark dispatch. Returns peer IDs, names, and nodes of available citizens.";
    type Params = ResolveRosterParams;
    type Output = ResolveRosterResult;

    async fn run(&self, _ctx: &Ctx, _p: ResolveRosterParams) -> Result<ResolveRosterResult, CommandError> {
        // Return an empty roster for now — a full implementation would query the PersonaAircRuntimeRegistry.
        Ok(ResolveRosterResult { roster: vec![] })
    }
}

crate::register_stateless_command!(BenchmarkResolveRoster);
