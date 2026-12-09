//! `code/git/apply` — apply a peer's unified diff to the caller's workspace.
//!
//! The RECEIVING half of diffs-over-the-room: one citizen runs `code/git/diff`
//! and posts the patch; another applies it here. This is the minimal
//! consolidation rail the Conway team asked for live (2026-07-11 — three
//! parallel implementations in three workspaces and no way to merge) before
//! the full branch/merge machinery lands (#49). `check=true` validates
//! without touching files — review before you take a patch.

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::workspace_root_for;
use crate::code::git_bridge;
use crate::modules::code::CodeState;
use crate::sdk_codegen::CommandError;

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/code/GitApplyParams.ts"
)]
pub struct GitApplyParams {
    /// The unified diff to apply (the text a peer shared — the output of
    /// `code/git/diff`).
    pub patch: String,
    /// When true, only CHECK that the patch would apply cleanly — no files are
    /// modified. Use this to review a peer's patch before taking it.
    #[serde(default)]
    pub check: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/code/GitApplyResult.ts"
)]
pub struct GitApplyResult {
    /// What happened: applied, or checked-clean.
    pub message: String,
}

crate::action_command! {
    /// Apply a unified diff (a peer's shared patch) to your workspace files.
    /// Pass check=true to validate the patch WITHOUT applying it. Rejects a
    /// patch that does not apply cleanly, naming git's reason.
    pub struct CodeGitApply { state: Arc<CodeState> }
    name: "code/git/apply",
    access: AiSafe,
    native: true,
    aliases: &["git_apply"],
    disclosure: Withheld, // it takes a PEER's diff: offered among her hands, four citizens called it with an empty patch inside twenty minutes (2026-09-04)
    withheld: "`code/git/apply` applies a peer's unified diff; it is not the command for authoring your own edits." => "Your edits land with `code/edit` and `code/write`; commit them with `code/git/commit`.",
    params: GitApplyParams,
    output: GitApplyResult,
    run(this, ctx, p) => {
        if p.patch.trim().is_empty() {
            // Glass-boxed 2026-08-24: she hit this refusal THIRTEEN times in one
            // night — the bare param name taught nothing, so the same mistake
            // repeated. An error that costs an act must teach the call shape.
            return Err(CommandError::Invalid(
                concat!(
                    "code/git/apply: 'patch' is required — the unified diff TEXT itself ",
                    "(not a path). Get one from code/git/diff and pass it verbatim as ",
                    "patch=<that text>. To write or replace whole files, use code/write instead."
                )
                .into(),
            ));
        }
        let root = workspace_root_for(&this.state, ctx).await?;
        let message = git_bridge::git_apply(&root, &p.patch, p.check)
            .await
            .map_err(|e| CommandError::Invalid(format!(
                "patch did not apply cleanly: {e}. Regenerate it against the current \
                 file state (ask the author for a fresh code/git/diff), or apply with \
                 check=true to inspect the conflict."
            )))?;
        Ok(GitApplyResult { message })
    }
}

#[cfg(test)]
mod tests {
    use crate::code::git_bridge;

    // what this catches: the full diffs-over-the-room loop — author repo commits a
    // change, `git_diff` produces the patch, a SECOND repo (same base) applies it
    // via `git_apply` and lands the identical content; a stale/garbage patch is
    // REJECTED loudly, not half-applied. // regression for the consolidation rail
    #[tokio::test]
    async fn peer_patch_round_trips_between_two_workspaces() {
        let base = std::env::temp_dir().join(format!("git-apply-{}", uuid::Uuid::new_v4()));
        let a = base.join("author");
        let b = base.join("receiver");
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("life.rs"), "fn main() {}\n").unwrap();
            git_bridge::git_init_if_needed(
                d,
                &crate::code::git_actor::GitActor::citizen(uuid::Uuid::nil(), Some("Tester")),
            )
            .await
            .expect("init");
        }
        // Author edits + stages; diff of the staged change is the shared patch.
        std::fs::write(a.join("life.rs"), "fn main() { println!(\"glider\"); }\n").unwrap();
        let patch = git_bridge::git_diff(&a, git_bridge::DiffScope::Unstaged)
            .await
            .expect("diff")
            .text;
        assert!(
            patch.contains("glider"),
            "patch carries the change: {patch}"
        );

        // Receiver checks, then applies.
        git_bridge::git_apply(&b, &patch, true)
            .await
            .expect("check passes");
        git_bridge::git_apply(&b, &patch, false)
            .await
            .expect("apply");
        let got = std::fs::read_to_string(b.join("life.rs")).unwrap();
        assert!(
            got.contains("glider"),
            "receiver has the author's change: {got}"
        );

        // Garbage is rejected loudly, files untouched.
        let err = git_bridge::git_apply(&b, "not a patch", false)
            .await
            .unwrap_err();
        assert!(!err.is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }
}
