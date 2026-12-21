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
    /// An EXPLICIT override that does not resolve names itself; the default path keeps
    /// [`SettleRefusal::HeadUnresolvable`]. Both carry the bounded route's typed outcome.
    #[error("the base ref could not be resolved to a commit in the solver's workspace ({outcome})")]
    BaseUnresolvable { outcome: &'static str },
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
    const EFFECT: continuum_base::tool_effect::ToolEffect = continuum_base::tool_effect::ToolEffect::Changes;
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
        let base_ref = base.unwrap_or("HEAD"); // unwrap_or: "HEAD" is exactly what this command diffed against before base_commit existed; the resolution below refuses an unresolvable ref through a typed cause, so no unknown is laundered into a value.

        // Resolve the base to an exact commit sha BEFORE it can reach `git diff` as a bare argument
        // (#6485 review): a caller-supplied value starting with '-' would otherwise be taken as an
        // option — `--output=<path>` writes the patch to a file and leaves stdout empty — so every
        // ref goes through --end-of-options, which makes even a leading '-' resolve AS A REF (and
        // fail honestly when it is not one). ^{commit} pins the resolution to a commit sha. The one
        // resolved sha feeds both the diff and the reported base_commit: no window for the caller's
        // moving ref to drift from what was actually captured, in either branch.
        let rev_arg = format!("{base_ref}^{{commit}}");
        let resolved = crate::system_resources::bounded_command::probe(
            "git",
            &["-C", ws.as_str(), "rev-parse", "--verify", "--end-of-options", rev_arg.as_str()],
            std::time::Duration::from_secs(10),
        );
        let base_commit = match resolved.stdout_if_ok() {
            Some(sha) => sha.trim().to_string(),
            None => {
                // An explicit override that does not resolve names itself; the default path keeps its own cause.
                return Err(refused(match base {
                    Some(_) => SettleRefusal::BaseUnresolvable { outcome: resolved.outcome() },
                    None => SettleRefusal::HeadUnresolvable { outcome: resolved.outcome() },
                }));
            }
        };

        // Capture git diff through the bounded route: a safety deadline, not a prediction of
        // git latency. A workspace that is unreadable or not a checkout refuses with its
        // typed outcome instead of a formatted String — against the resolved sha above.
        let probed = crate::system_resources::bounded_command::probe(
            "git",
            &["-C", ws.as_str(), "diff", "--no-color", base_commit.as_str()],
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

#[cfg(test)]
mod settle_artifact_tests {
    use super::*;

    // what this catches: the #6485 review's two findings on `benchmark/settle`'s base override.
    // A caller-supplied ref reached `git diff` as a bare argument, so an option-shaped value
    // (`--output=<path>`) was executed by git instead of resolved — writing the patch to a file
    // and returning empty stdout — and the result reported the caller's moving ref string rather
    // than the commit actually captured. Both halves are pinned here: the override resolves
    // through --end-of-options BEFORE it can reach diff, the report carries the resolved sha (a
    // tag name comes back as its commit), the default path still reports HEAD's sha, and an
    // option-shaped override is a typed refusal that writes nothing anywhere.
    #[tokio::test]
    async fn the_base_override_resolves_to_a_sha_or_is_refused_without_side_effects() {
        let root = tempfile::tempdir().expect("test: temporary git repository"); // test: a fixture step that must succeed
        let ws = root.path().to_str().expect("test: UTF-8 temporary path"); // test: a fixture step that must succeed
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root.path())
                .output()
                .expect("test: git is required for the settle fixture"); // test: a fixture step that must succeed
            assert!(out.status.success(), "git {args:?} failed in the fixture setup"); // test: a fixture step that must succeed
            String::from_utf8(out.stdout).expect("test: git metadata is UTF-8") // test: a fixture step that must succeed
        };
        git(&["init", "--quiet"]);
        std::fs::write(root.path().join("code.txt"), "before\n").expect("test: seed text"); // test: a fixture step that must succeed
        git(&["add", "."]);
        git(&[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "base",
        ]);
        let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string(); // test: a fixture step that must succeed
        git(&["tag", "v-base"]);
        std::fs::write(root.path().join("code.txt"), "after\n").expect("test: changed text"); // test: a fixture step that must succeed

        // The override path: a tag NAME as base_commit. The artifact is the diff against the tagged
        // commit, and the report carries the resolved sha — not the string the caller passed.
        let settled = BenchmarkSettle.run(
            &Ctx::default(),
            SettleArtifactParams {
                card_id: "settle-override-fixture".to_string(),
                workspace: Some(ws.to_string()),
                base_commit: Some("v-base".to_string()),
            },
        )
        .await
        .expect("test: the tag override settles"); // test: a fixture step that must succeed
        assert_eq!(settled.base_commit, base_sha, "the reported base is the resolved commit sha, not the caller's ref string");
        assert!(
            settled.patch.contains("+after") && settled.patch.contains("-before"),
            "the patch is the diff against the resolved override"
        );
        assert_eq!(settled.files_changed, 1, "one file changed between the tagged base and the worktree");

        // The default path (no override) keeps its contract through the same resolution: HEAD's sha,
        // the same diff it always produced.
        let defaulted = BenchmarkSettle.run(
            &Ctx::default(),
            SettleArtifactParams {
                card_id: "settle-override-fixture".to_string(),
                workspace: Some(ws.to_string()),
                base_commit: None,
            },
        )
        .await
        .expect("test: the default path settles"); // test: a fixture step that must succeed
        assert_eq!(defaulted.base_commit, base_sha, "with no override the report is HEAD's resolved sha");
        assert!(defaulted.patch.contains("+after"), "the default patch is unchanged in content");

        // The injection half: an option-shaped override must be refused as a typed cause and never
        // handed to git as an argument — the path it names stays unwritten.
        let injected = root.path().join("injected-output.txt");
        let err = BenchmarkSettle.run(
            &Ctx::default(),
            SettleArtifactParams {
                card_id: "settle-override-fixture".to_string(),
                workspace: Some(ws.to_string()),
                base_commit: Some(format!("--output={}", injected.display())),
            },
        )
        .await
        .expect_err("test: an option-shaped base is refused, not executed"); // test: the refusal IS this arm's assertion
        assert!(matches!(err, CommandError::Refused(_)), "the cause is typed (Refused), never a formatted string");
        assert!(!injected.exists(), "--output never reached git as an option: nothing was written outside stdout");
    }
}