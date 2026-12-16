//! `code/github/pr-comment` — comment on a GitHub pull request (review participation).

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::pr_checks::{CodeGithubPrChecks, GithubPrChecksParams};
use super::pr_head::{GithubLogDetail, PrAddress};
use super::pr_view::GithubPrState;
use super::{run_gh, workspace_root_for};
use crate::modules::code::CodeState;
use crate::sdk_codegen::{Category, CommandError, NextCall, NextMoves, Refusal, RefusalCause, VerbRef};

const PR_CHECKS: VerbRef<CodeGithubPrChecks> = VerbRef::in_hands();

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubPrCommentParams.ts")]
pub struct GithubPrCommentParams {
    /// `owner/name`; omit for your workspace's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo: Option<String>,
    /// The pull request number to comment on.
    #[ts(type = "number")]
    pub number: u64,
    /// The comment body (markdown) — your review feedback, question, or update.
    #[ts(type = "string")]
    #[schemars(with = "String")]
    pub body: continuum_base::non_empty_text::NonEmptyText,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubPrCommentResult.ts")]
pub struct GithubPrCommentResult {
    /// The URL of the posted comment.
    pub url: String,
}

crate::action_command! {
    /// Comment on a GitHub pull request (`gh pr comment`) — respond to review, ask a
    /// question, post an update. This is how you participate in a PR as a teammate.
    /// Returns the comment URL.
    pub struct CodeGithubPrComment { state: Arc<CodeState> }
    name: "code/github/pr-comment",
    access: AiSafe,
    native: true, // offered like Claude's (Joel, 2026-09-28); the 9/03 spam cause, must-use pressure, was fixed in #3684
    effect: Changes,
    params: GithubPrCommentParams,
    output: GithubPrCommentResult,
    run(this, ctx, p) => {
        let root = workspace_root_for(&this.state, ctx).await?;
        let pr = PrAddress { repo: p.repo.as_deref(), number: p.number };
        let mut read = pr.gh_args(&["pr", "view"]);
        read.extend(["--json", "state,url"].map(str::to_string));
        Target::read(&run_gh(root.clone(), read).await?).and_then(Target::open).map_err(|cause| refused(cause, &p))?;
        let mut args = pr.gh_args(&["pr", "comment"]);
        args.extend(["--body".to_string(), super::attributed(p.body.as_str().to_string(), ctx)]);
        let url = run_gh(root, args).await?;
        Ok(GithubPrCommentResult { url })
    }
}

/// The pull request a comment would land on, read before anything is posted.
#[derive(Debug, PartialEq, Eq, Deserialize)]
struct Target {
    state: GithubPrState,
    url: String,
}

/// Why nothing was posted. It names the PR by URL: the same number in another repository is another
/// PR, and the caller has to see which one was read.
#[derive(Debug, thiserror::Error)]
enum CommentRefusal {
    /// Four of the seven junk comments residents posted since 09-28 went to PR #1, merged 2025-04-09,
    /// each a public comment under the operator's account (card 87f1b05f).
    #[error("{url} is {state:?}, and only an open pull request takes a comment, so nothing was posted; to comment in another repository, name it in `repo`")]
    NotOpen { url: String, state: GithubPrState },
    #[error("GitHub's answer about the pull request did not read, so nothing was posted: {0}")]
    Unread(#[from] serde_json::Error),
}

impl RefusalCause for CommentRefusal {
    fn category(&self) -> Category {
        Category::Invalid
    }
}

impl Target {
    fn read(viewed: &str) -> Result<Self, CommentRefusal> {
        Ok(serde_json::from_str(viewed.trim())?)
    }

    fn open(self) -> Result<(), CommentRefusal> {
        match self.state {
            GithubPrState::Open => Ok(()),
            GithubPrState::Closed | GithubPrState::Merged => Err(CommentRefusal::NotOpen { url: self.url, state: self.state }),
        }
    }
}

/// `cause` as the refusal she reads, with the read that shows her which pull request it was.
fn refused(cause: CommentRefusal, request: &GithubPrCommentParams) -> CommandError {
    let read = GithubPrChecksParams { repo: request.repo.clone(), number: request.number, log: GithubLogDetail::Failure };
    match NextCall::new(PR_CHECKS, &read, "where that pull request stands at its head; add `repo` to read the one in another repository") {
        Ok(next) => Refusal::new(cause, NextMoves::call(next)).into(),
        Err(unwritable) => CommandError::Internal(unwritable.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a blank comment posted publicly. The body's type holds text, so it never parses.
    #[test]
    fn a_blank_body_never_parses() {
        assert!(serde_json::from_value::<GithubPrCommentParams>(serde_json::json!({ "number": 1, "body": "   " })).is_err());
    }

    // what this catches (card 87f1b05f): a public comment posted on a PR nobody works on. Only
    // an OPEN PR takes one; a merged or closed one is refused by its URL, because a review of airc's
    // #1752 was answered "merged" about continuum's #1752 (2026-12-17) and nothing said which was read.
    #[test]
    fn only_an_open_pr_takes_a_comment() {
        let target = |state: &str| Target::read(&format!(r#"{{"state":"{state}","url":"https://github.com/acme/widgets/pull/7"}}"#)).expect("a PR");
        assert!(target("OPEN").open().is_ok());
        for state in ["MERGED", "CLOSED"] {
            let refusal = target(state).open().expect_err("not open");
            assert!(matches!(&refusal, CommentRefusal::NotOpen { url, .. } if url.ends_with("acme/widgets/pull/7")), "{refusal}");
        }
        assert!(matches!(Target::read(""), Err(CommentRefusal::Unread(_))), "an unread state is not OPEN");
    }
}
