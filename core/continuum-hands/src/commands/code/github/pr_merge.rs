//! `code/github/pr-merge` — land a pull request as a careful teammate does, through the operator's
//! brokered `gh` (usable by a citizen, never readable). The command applies the gate itself
//! ([`super::merge_gate`]): open and ready, every check green at the head, mergeable, and for a PR a
//! board card links, a recorded independent pass at that head. The merge pins the head it judged
//! (`--match-head-commit`), so a push after the read never lands unjudged. Residents could open PRs
//! and never land one (2026-11-14: Joel, "Persona can merge and review too").

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use super::card_verdict::BoardsUnread;
use super::merge_fact::{merge, GithubMergeBoard, GithubMergeLanding, OnGithub};
use super::merge_gate::{refused, MergeRefusal};
use super::pr_head::PrAddress;
use super::workspace_root_for;
use crate::modules::code::CodeState;

/// How the pull request's commits land on its base.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeMethod.ts")]
pub enum GithubMergeMethod {
    #[default]
    Squash,
    Merge,
    Rebase,
}

impl GithubMergeMethod {
    pub(super) fn flag(self) -> &'static str {
        match self {
            GithubMergeMethod::Squash => "--squash",
            GithubMergeMethod::Merge => "--merge",
            GithubMergeMethod::Rebase => "--rebase",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubPrMergeParams.ts")]
pub struct GithubPrMergeParams {
    /// `owner/name`; omit for your workspace's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub repo: Option<String>,
    /// PR number.
    #[ts(type = "number")]
    pub number: u64,
    /// Default squash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub method: Option<GithubMergeMethod>,
}

impl GithubPrMergeParams {
    pub fn address(&self) -> PrAddress<'_> {
        PrAddress { repo: self.repo.as_deref(), number: self.number }
    }
}

/// The board card's passing review that let a linked pull request merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeReview.ts")]
pub struct GithubMergeReview {
    #[ts(type = "string")]
    pub card: Uuid,
    #[ts(type = "string")]
    pub reviewer: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubPrMergeResult.ts")]
pub struct GithubPrMergeResult {
    #[ts(type = "number")]
    pub number: u64,
    pub url: String,
    pub method: GithubMergeMethod,
    /// The head commit that landed: the one its checks and its review covered.
    pub head: String,
    /// The linked card's passing review, when a card links the pull request.
    #[ts(optional)]
    pub review: Option<GithubMergeReview>,
    pub landing: GithubMergeLanding,
    /// The card that allowed the merge, as its board now holds it.
    pub board: GithubMergeBoard,
}

crate::action_command! {
    /// Merge a PR: only when open, every check at its head green, mergeable, and a linked card's
    /// head passed another's review.
    pub struct CodeGithubPrMerge { state: Arc<CodeState> }
    name: "code/github/pr-merge",
    access: AiSafe,
    native: true, // her finishing verb, as Claude's; one help away (OnDemand)
    disclosure: OnDemand,
    params: GithubPrMergeParams,
    output: GithubPrMergeResult,
    run(this, ctx, p) => {
        let root = workspace_root_for(&this.state, ctx).await?;
        let boards = this.state.card_boards.get().ok_or_else(|| refused(MergeRefusal::BoardsUnread { number: p.number, unread: BoardsUnread::NotBound }, &p))?;
        merge(&OnGithub { root: &root, request: &p }, boards.as_ref(), ctx, &p).await
    }
}
