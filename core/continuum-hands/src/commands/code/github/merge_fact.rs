//! A merge, from the judged head to the board's fact. `gh pr merge` answering success is not a merge: a merge queue or
//! auto-merge takes the request and lands it later, so the pull request is read back, and each card that allowed the
//! merge is recorded merged only when GitHub says it merged exactly the head its review covered into the branch its link
//! targets (the approval's own provenance, never a fresh read of an already merged pull request). Its board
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

use airc_lib::{ApprovedMerge, MergeRecorded, WorkCardId};

use super::card_verdict::{linked_cards, verdict_at_head, Approval, CardBoards, LinkedReview};
use super::merge_gate::{judge, refused, MergeRefusal};
use super::pr_head::{read_at_head, PrAtHead, PrHeadUnread};
use super::pr_merge::{GithubMergeMethod, GithubMergeReview, GithubPrMergeParams, GithubPrMergeResult};
use super::pr_view::GithubPrState;
use super::{run_gh_owned, GhRunError};
use crate::sdk_codegen::{CommandError, Ctx};

/// The pull request as GitHub reads it after the merge was asked for. One closed unmerged reads as none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadBack {
    Merged { head: GitObjectId, base: String, at_ms: u64 },
    /// Still open: a merge queue or auto-merge holds it.
    Open,
}

/// What happened to the pull request on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeLanding.ts")]
pub enum GithubMergeLanding {
    /// Merged by this call.
    Landed { method: GithubMergeMethod },
    /// Merged before this call; nothing was merged again. How it landed is not this call's to say.
    AlreadyMerged,
    /// GitHub took the merge and has not landed it (a merge queue or auto-merge); asking again once it lands records it.
    Queued { method: GithubMergeMethod },
    /// GitHub took the merge and it could not be read back, so nothing is recorded yet. It is not a failed merge:
    /// asking again reads it and records it, and never merges it twice.
    Unconfirmed { method: GithubMergeMethod, why: String },
}

/// What a card that allowed the merge holds of it on its board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "snake_case")]
#[ts(export, export_to = "../../../protocol/typescript/code/GithubMergeCard.ts")]
pub enum GithubMergeCard {
    /// The merge has not landed, or could not be read back, so the card is not recorded yet.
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
    /// Merged, and the board did not take the fact; asking again records it, without merging again, while the card
    /// is still what was approved.
    Unrecorded {
        #[ts(type = "string")]
        card: Uuid,
        why: String,
    },
    /// GitHub merged a head or branch other than the approved one: no fact is recorded for an unreviewed merge.
    Diverged {
        #[ts(type = "string")]
        card: Uuid,
        approved_head: String,
        merged_head: String,
        approved_base: String,
        merged_base: String,
    },
}

/// What the board is to do with one approval, given the pull request as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// Merged as approved: record it.
    Record { at_ms: u64 },
    Card(GithubMergeCard),
}

/// What `back` means for `approval`. Pure.
pub fn settle(approval: &Approval, back: &ReadBack) -> Settled {
    let card = approval.card;
    match back {
        ReadBack::Open => Settled::Card(GithubMergeCard::Pending { card }),
        ReadBack::Merged { head, base, at_ms } if *head == approval.head && base == approval.base.as_str() => Settled::Record { at_ms: *at_ms },
        ReadBack::Merged { head, base, .. } => Settled::Card(GithubMergeCard::Diverged {
            card,
            approved_head: approval.head.to_string(),
            merged_head: head.to_string(),
            approved_base: approval.base.as_str().to_owned(),
            merged_base: base.to_owned(),
        }),
    }
}

/// The pull request's side of a merge: read at its head, merge pinned to it, read back.
#[async_trait::async_trait]
pub trait PullRequest: Send + Sync {
    async fn at_head(&self) -> Result<PrAtHead, GhRunError>;
    async fn land(&self, judged: &PrAtHead, method: GithubMergeMethod) -> Result<(), GhRunError>;
    /// `None`: closed without merging.
    async fn read_back(&self) -> Result<Option<ReadBack>, GhRunError>;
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

/// `viewed` (the read back's one row) as a [`ReadBack`], `None` when closed unmerged; a merged pull request with no
/// merge time or a head that is not a commit is an incomplete answer.
fn read_back_of(viewed: &str) -> Result<Option<ReadBack>, PrHeadUnread> {
    let row: ReadBackRow = serde_json::from_str(viewed)?;
    match (row.state, row.merged_at_ms) {
        (GithubPrState::Open, _) => Ok(Some(ReadBack::Open)),
        (GithubPrState::Closed, _) => Ok(None),
        (GithubPrState::Merged, Some(at_ms)) => {
            let head = GitObjectId::new(row.head)?;
            Ok(Some(ReadBack::Merged { head, base: row.base, at_ms }))
        }
        (GithubPrState::Merged, None) => Err(PrHeadUnread::NoMergeTime),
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

    async fn read_back(&self) -> Result<Option<ReadBack>, GhRunError> {
        let mut args = self.request.address().gh_args(&["pr", "view"]);
        args.extend(["--json".to_string(), "state,headRefOid,baseRefName,mergedAt".to_string(), "--jq".to_string(), READ_BACK.to_string()]);
        let viewed = run_gh_owned(self.root, &args, None).await?;
        read_back_of(&viewed).map_err(|unread| GhRunError::Incomplete { args: args.join(" "), code: Some(0), note: unread.to_string() })
    }
}

/// What the caller's boards say about merging `pr` at its head.
async fn linked_review(boards: &dyn CardBoards, ctx: &Ctx, pr: &PrAtHead) -> Result<LinkedReview, MergeRefusal> {
    let number = pr.number;
    let repo = pr.repo().ok_or_else(|| MergeRefusal::UnnamedRepository { number, url: pr.url.to_owned() })?;
    let read = boards.boards(ctx).await.map_err(|unread| MergeRefusal::BoardsUnread { number, unread })?;
    Ok(verdict_at_head(&linked_cards(&read, &repo, number), &pr.head))
}

/// Merge `request`'s pull request when the gate allows it, or record one already merged, then put the confirmed merge
/// on the card that allowed it.
pub async fn merge(pull: &dyn PullRequest, boards: &dyn CardBoards, ctx: &Ctx, request: &GithubPrMergeParams) -> Result<GithubPrMergeResult, CommandError> {
    let judged = pull.at_head().await?;
    let review = linked_review(boards, ctx, &judged).await.map_err(|cause| refused(cause, request))?;
    Merging { pull, boards, ctx, request }.land_and_record(judged, review).await
}

/// One ask to merge: the pull request, the boards its fact goes to, and who asks.
struct Merging<'a> {
    pull: &'a dyn PullRequest,
    boards: &'a dyn CardBoards,
    ctx: &'a Ctx,
    request: &'a GithubPrMergeParams,
}

impl Merging<'_> {
    /// The board's answer to recording `approval`'s card merged at `at_ms`. Why it was refused is in her result.
    async fn record(&self, judged: &PrAtHead, approval: &Approval, at_ms: u64) -> GithubMergeCard {
        let card = approval.card;
        let Some(repo) = judged.repo() else {
            return GithubMergeCard::Unrecorded { card, why: format!("the pull request's URL {} names no repository", judged.url) };
        };
        let merge = ApprovedMerge {
            room: approval.room,
            card_id: WorkCardId::from_uuid(card),
            submission: approval.submission,
            head: approval.head.clone(),
            review: approval.review,
            repo,
            number: judged.number,
            base: approval.base.clone(),
            merged_at_ms: at_ms,
        };
        match self.boards.record_merged(self.ctx, &merge).await {
            Ok(MergeRecorded::Published { .. }) => GithubMergeCard::Recorded { card },
            Ok(MergeRecorded::AlreadyRecorded) => GithubMergeCard::AlreadyRecorded { card },
            Err(unrecorded) => GithubMergeCard::Unrecorded { card, why: unrecorded.to_string() },
        }
    }

    /// The merge of `judged`, which the boards judged as `review`, and its fact on the card.
    async fn land_and_record(&self, judged: PrAtHead, review: LinkedReview) -> Result<GithubPrMergeResult, CommandError> {
        let landed_by = if judged.state == GithubPrState::Merged {
            if let LinkedReview::Gap { card, gap } = review {
                return Err(refused(MergeRefusal::Review { number: judged.number, card, gap }, self.request));
            }
            None
        } else {
            judge(&judged, &review).map_err(|cause| refused(cause, self.request))?;
            let method = self.request.method.unwrap_or_default(); // unwrap_or_default: no method named is a squash, the declared default
            self.pull.land(&judged, method).await?;
            Some(method)
        };
        let approvals = match review {
            LinkedReview::Passed(approvals) => approvals,
            LinkedReview::NotLinked | LinkedReview::Gap { .. } => Vec::new(),
        };
        let read = match (landed_by, self.pull.read_back().await) {
            // GitHub took this call's merge: a read refused after it is said as that, never as a merge that failed
            (Some(method), Err(unread)) => {
                let cards = approvals.iter().map(|approval| GithubMergeCard::Pending { card: approval.card }).collect();
                return Ok(answer(judged, &approvals, GithubMergeLanding::Unconfirmed { method, why: unread.to_string() }, cards));
            }
            (_, read) => read?,
        };
        let Some(back) = read else {
            return Err(refused(MergeRefusal::NotOpen { number: judged.number, state: GithubPrState::Closed }, self.request));
        };
        let landing = match (landed_by, &back) {
            (Some(method), ReadBack::Open) => GithubMergeLanding::Queued { method },
            (Some(method), ReadBack::Merged { .. }) => GithubMergeLanding::Landed { method },
            (None, _) => GithubMergeLanding::AlreadyMerged,
        };
        let cards = futures::future::join_all(approvals.iter().map(|approval| async {
            match settle(approval, &back) {
                Settled::Record { at_ms } => self.record(&judged, approval, at_ms).await,
                Settled::Card(card) => card,
            }
        }))
        .await;
        Ok(answer(judged, &approvals, landing, cards))
    }
}

/// What she is told of the merge of `judged`, which `approvals` allowed.
fn answer(judged: PrAtHead, approvals: &[Approval], landing: GithubMergeLanding, cards: Vec<GithubMergeCard>) -> GithubPrMergeResult {
    let reviews = approvals.iter().map(|approval| GithubMergeReview { card: approval.card, reviewer: approval.reviewer }).collect();
    GithubPrMergeResult { number: judged.number, url: judged.url, head: judged.head.to_string(), reviews, landing, cards }
}

#[cfg(test)]
mod tests;
