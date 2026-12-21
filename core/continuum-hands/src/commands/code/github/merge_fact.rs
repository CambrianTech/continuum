//! A merge, from the judged head to the board's fact. `gh pr merge` answering success is not a merge: a merge queue or
//! auto-merge takes the request and lands it later, so the pull request is read back, and the card that allowed the
//! merge is recorded merged only when GitHub says it merged exactly the head and base that were judged. Its board
//! learns it here, from the one command that landed it (2026-12-21: #6412 merged on GitHub, its card read review,
//! because only airc's own merger ever published the fact).
//!
//! Calling it again is how a merge whose fact did not reach the board (a failed publish, a crash after the land, a
//! merge that was still queued) is recorded: an already merged pull request is never merged again, only recorded, and
//! a card already merged publishes nothing.

use std::path::Path;

use airc_work::GitObjectId;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use super::card_verdict::{linked_cards, verdict_at_head, CardBoards, LinkedReview, MergeRecorded, MergedPr};
use super::merge_gate::{judge, refused, MergeRefusal};
use super::pr_head::{read_at_head, PrAtHead};
use super::pr_merge::{GithubMergeMethod, GithubMergeReview, GithubPrMergeParams, GithubPrMergeResult};
use super::pr_view::GithubPrState;
use super::{run_gh_owned, GhRunError};
use crate::sdk_codegen::{CommandError, Ctx};

/// The pull request as GitHub reads it after the merge was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBack {
    Merged { head: GitObjectId, base: String, at_ms: u64 },
    /// Still open: a merge queue or auto-merge holds it.
    Open,
    Closed,
}

/// What happened to the pull request on GitHub.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeLanding.ts")]
pub enum GithubMergeLanding {
    /// Merged by this call.
    Landed,
    /// Merged before this call; nothing was merged again.
    AlreadyMerged,
    /// GitHub took the merge and has not landed it (a merge queue or auto-merge); asking again once it lands records it.
    Queued,
}

/// What the board holds of the merge, for the card that allowed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeBoard.ts")]
pub enum GithubMergeBoard {
    /// No card links the pull request.
    NotLinked,
    /// The merge has not landed, so the card is not recorded yet.
    Pending {
        #[ts(type = "string")]
        card: Uuid,
    },
    Recorded {
        #[ts(type = "string")]
        card: Uuid,
    },
    AlreadyRecorded {
        #[ts(type = "string")]
        card: Uuid,
    },
    /// Merged, and the board did not take the fact; asking again records it without merging again.
    Unrecorded {
        #[ts(type = "string")]
        card: Uuid,
        why: String,
    },
    /// GitHub merged a head or base other than the one reviewed: no fact is recorded for an unreviewed merge.
    Diverged {
        #[ts(type = "string")]
        card: Uuid,
        judged_head: String,
        merged_head: String,
        judged_base: String,
        merged_base: String,
    },
}

/// What the board is to do with the pull request as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// Merged as judged: record it on `card`.
    Record { card: Uuid, at_ms: u64 },
    Board(GithubMergeBoard),
}

/// What `back` means for the card that allowed the merge of `judged`. Pure: the pull request was read once before the
/// merge and once after. `None` when it reads closed unmerged.
pub fn settle(card: Option<Uuid>, judged: &PrAtHead, back: &ReadBack) -> Option<Settled> {
    let Some(card) = card else {
        return matches!(back, ReadBack::Merged { .. } | ReadBack::Open).then_some(Settled::Board(GithubMergeBoard::NotLinked));
    };
    match back {
        ReadBack::Open => Some(Settled::Board(GithubMergeBoard::Pending { card })),
        ReadBack::Closed => None,
        ReadBack::Merged { head, base, at_ms } if *head == judged.head && *base == judged.base => Some(Settled::Record { card, at_ms: *at_ms }),
        ReadBack::Merged { head, base, .. } => Some(Settled::Board(GithubMergeBoard::Diverged {
            card,
            judged_head: judged.head.to_string(),
            merged_head: head.to_string(),
            judged_base: judged.base.to_owned(),
            merged_base: base.to_owned(),
        })),
    }
}

/// The pull request's side of a merge: read at its head, merge pinned to it, read back.
#[async_trait::async_trait]
pub trait PullRequest: Send + Sync {
    async fn at_head(&self) -> Result<PrAtHead, GhRunError>;
    async fn land(&self, judged: &PrAtHead, method: GithubMergeMethod) -> Result<(), GhRunError>;
    async fn read_back(&self) -> Result<ReadBack, GhRunError>;
}

/// The pull request on GitHub, through the operator's brokered `gh`.
pub struct OnGithub<'a> {
    pub root: &'a Path,
    pub request: &'a GithubPrMergeParams,
}

/// The fields of the read back: gh's own jq turns `mergedAt` into epoch milliseconds, so nothing here parses a date.
const READ_BACK: &str = r#"{state, head: .headRefOid, base: .baseRefName, merged_at_ms: (if .mergedAt then (.mergedAt | fromdateiso8601 * 1000) else null end)}"#;

#[derive(Deserialize)]
struct ReadBackRow {
    state: GithubPrState,
    head: String,
    base: String,
    merged_at_ms: Option<u64>,
}

/// `viewed` (the read back's one row) as a [`ReadBack`]; a merged pull request with no merge time or a head that is
/// not a commit is an incomplete answer.
fn read_back_of(viewed: &str) -> Result<ReadBack, String> {
    let row: ReadBackRow = serde_json::from_str(viewed).map_err(|error| error.to_string())?;
    match (row.state, row.merged_at_ms) {
        (GithubPrState::Open, _) => Ok(ReadBack::Open),
        (GithubPrState::Closed, _) => Ok(ReadBack::Closed),
        (GithubPrState::Merged, Some(at_ms)) => {
            let head = GitObjectId::new(row.head).map_err(|error| error.to_string())?;
            Ok(ReadBack::Merged { head, base: row.base, at_ms })
        }
        (GithubPrState::Merged, None) => Err("a merged pull request with no mergedAt".to_string()),
    }
}

#[async_trait::async_trait]
impl PullRequest for OnGithub<'_> {
    async fn at_head(&self) -> Result<PrAtHead, GhRunError> {
        read_at_head(self.root, &self.request.address()).await
    }

    async fn land(&self, judged: &PrAtHead, method: GithubMergeMethod) -> Result<(), GhRunError> {
        let mut args = self.request.address().gh_args(&["pr", "merge"]);
        args.extend([method.flag().to_string(), "--match-head-commit".to_string(), judged.head.to_string()]);
        run_gh_owned(self.root, &args, None).await.map(drop)
    }

    async fn read_back(&self) -> Result<ReadBack, GhRunError> {
        let mut args = self.request.address().gh_args(&["pr", "view"]);
        args.extend(["--json".to_string(), "state,headRefOid,baseRefName,mergedAt".to_string(), "--jq".to_string(), READ_BACK.to_string()]);
        let viewed = run_gh_owned(self.root, &args, None).await?;
        read_back_of(&viewed).map_err(|note| GhRunError::Incomplete { args: args.join(" "), code: Some(0), note })
    }
}

/// What the caller's boards say about merging `pr` at its head.
async fn linked_review(boards: &dyn CardBoards, ctx: &Ctx, pr: &PrAtHead) -> Result<LinkedReview, MergeRefusal> {
    let number = pr.number;
    let repo = pr.repo().ok_or_else(|| MergeRefusal::UnnamedRepository { number, url: pr.url.to_owned() })?;
    let read = boards.boards(ctx).await.map_err(|unread| MergeRefusal::BoardsUnread { number, unread })?;
    Ok(verdict_at_head(&linked_cards(&read, &repo, number), &pr.head))
}

/// The board's answer to recording `card` merged at `at_ms`.
async fn record(boards: &dyn CardBoards, ctx: &Ctx, judged: &PrAtHead, card: Uuid, at_ms: u64) -> GithubMergeBoard {
    let Some(repo) = judged.repo() else {
        return GithubMergeBoard::Unrecorded { card, why: format!("the pull request's URL {} names no repository", judged.url) };
    };
    match boards.record_merged(ctx, &MergedPr { card, repo: &repo, number: judged.number, at_ms }).await {
        Ok(MergeRecorded::Recorded) => GithubMergeBoard::Recorded { card },
        Ok(MergeRecorded::AlreadyRecorded) => GithubMergeBoard::AlreadyRecorded { card },
        Err(unrecorded) => {
            continuum_base::probe!(class = "code.github.merge_fact_unrecorded", card = %card, number = judged.number, why = %unrecorded, "a confirmed merge's fact did not reach its card");
            GithubMergeBoard::Unrecorded { card, why: unrecorded.to_string() }
        }
    }
}

/// Merge `request`'s pull request when the gate allows it, or record one already merged, then put the confirmed merge
/// on the card that allowed it.
pub async fn merge(pull: &dyn PullRequest, boards: &dyn CardBoards, ctx: &Ctx, request: &GithubPrMergeParams) -> Result<GithubPrMergeResult, CommandError> {
    let judged = pull.at_head().await?;
    let review = linked_review(boards, ctx, &judged).await.map_err(|cause| refused(cause, request))?;
    land_and_record(pull, boards, ctx, request, judged, review).await
}

/// The merge of `judged`, which the boards judged as `review`, and its fact on the card.
async fn land_and_record(
    pull: &dyn PullRequest,
    boards: &dyn CardBoards,
    ctx: &Ctx,
    request: &GithubPrMergeParams,
    judged: PrAtHead,
    review: LinkedReview,
) -> Result<GithubPrMergeResult, CommandError> {
    let method = request.method.unwrap_or_default(); // unwrap_or_default: no method named is a squash, the declared default
    let landing = if judged.state == GithubPrState::Merged {
        if let LinkedReview::Gap { card, gap } = review {
            return Err(refused(MergeRefusal::Review { number: judged.number, card, gap }, request));
        }
        GithubMergeLanding::AlreadyMerged
    } else {
        judge(&judged, &review).map_err(|cause| refused(cause, request))?;
        pull.land(&judged, method).await?;
        GithubMergeLanding::Landed
    };
    let back = pull.read_back().await?;
    let (card, passed) = match review {
        LinkedReview::Passed { card, reviewer } => (Some(card), Some(GithubMergeReview { card, reviewer })),
        LinkedReview::NotLinked | LinkedReview::Gap { .. } => (None, None),
    };
    let landing = if back == ReadBack::Open { GithubMergeLanding::Queued } else { landing };
    let board = match settle(card, &judged, &back) {
        Some(Settled::Record { card, at_ms }) => record(boards, ctx, &judged, card, at_ms).await,
        Some(Settled::Board(board)) => board,
        None => return Err(refused(MergeRefusal::NotOpen { number: judged.number, state: GithubPrState::Closed }, request)),
    };
    Ok(GithubPrMergeResult { number: judged.number, url: judged.url, method, head: judged.head.to_string(), review: passed, landing, board })
}

#[cfg(test)]
mod tests;
