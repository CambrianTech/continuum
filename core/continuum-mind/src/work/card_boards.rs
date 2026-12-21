//! The boards a caller reads, for the hands' merge gate: every room her airc identity is subscribed
//! to, through her board index, each with its room. The hands cannot hold her identity (it lives here, in the roster),
//! so boot binds this reader into the code module's state, and `code/github/pr-merge` asks it for
//! the cards that may link a pull request before it merges one (card 5a94e88e), and records the merge on each card
//! that allowed it once GitHub confirms it.

use std::sync::Arc;

use airc_lib::{Airc, MarkPullRequestMerged, WorkCard, WorkCardId};
use airc_work::model::PullRequestRef;
use airc_work::CardState;
use continuum_hands::commands::code::github::card_verdict::{BoardsUnread, CardBoards, MergeRecorded, MergeUnrecorded, MergedPr, ScopedBoard};
use continuum_hands::commands::code::github::pr_merge::CodeGithubPrMerge;

use crate::persona::operator_peer::persona_runtime;
use crate::persona::work_board::her_boards::{her_boards, her_room, wrote};
use crate::persona::PersonaAircRuntimeRegistry;
use crate::sdk_codegen::{ActionCommand, Ctx};

#[cfg(test)]
mod tests;

/// The caller's boards, read as her: a resident as herself, an agent session as its self-peer, a
/// caller-less session as the operator (the one resolver, `operator_peer::acting_runtime`).
pub struct CallerCardBoards;

/// The airc identity the caller acts as.
fn caller(ctx: &Ctx) -> Result<Arc<Airc>, BoardsUnread> {
    let registry = PersonaAircRuntimeRegistry::try_global().ok_or(BoardsUnread::NoRoster)?;
    let runtime = persona_runtime(&registry, ctx, CodeGithubPrMerge::NAME).map_err(BoardsUnread::NoIdentity)?;
    Ok(Arc::clone(runtime.airc()))
}

#[async_trait::async_trait]
impl CardBoards for CallerCardBoards {
    async fn boards(&self, ctx: &Ctx) -> Result<Vec<ScopedBoard>, BoardsUnread> {
        let airc = caller(ctx)?;
        let read = her_boards(&airc).await.map_err(BoardsUnread::Board)?;
        Ok(read.into_iter().map(|(room, board)| ScopedBoard { room: room.channel, board }).collect())
    }

    async fn record_merged(&self, ctx: &Ctx, merged: &MergedPr<'_>) -> Result<MergeRecorded, MergeUnrecorded> {
        let airc = caller(ctx)?;
        record_merged_as(&airc, merged).await
    }
}

/// Whether `on_board`, read under its lifecycle lock, is still the card `merged` approved: it links the pull request
/// into the approved base, and its newest submission is the reviewed one at the approved head. `None` when it already
/// reads merged; else the link the fact names. Pure.
fn as_approved(on_board: &WorkCard, merged: &MergedPr<'_>) -> Result<Option<PullRequestRef>, MergeUnrecorded> {
    let approval = merged.approval;
    let link = on_board
        .pull_request
        .as_ref()
        .filter(|pr| pr.number == merged.number && pr.repo.as_str().eq_ignore_ascii_case(merged.repo) && pr.base == approval.base)
        .ok_or_else(|| MergeUnrecorded::Unlinked { card: approval.card, repo: merged.repo.to_owned(), number: merged.number, base: approval.base.as_str().to_owned() })?;
    let reviewed = on_board.submissions.first().is_some_and(|newest| newest.submission_id == approval.submission && newest.head.commit() == Some(&approval.head));
    if !reviewed {
        return Err(MergeUnrecorded::Superseded { card: approval.card, approved: approval.submission });
    }
    Ok((on_board.state != CardState::Merged).then(|| link.clone()))
}

/// `merged` recorded on its approval's card as `airc`, in its approval's room, under the card's lifecycle lock (the one
/// airc's own state changes take), the card re-read from the room's log under it: asks at once publish one fact, and a
/// card that changed since its approval publishes none.
pub async fn record_merged_as(airc: &Airc, merged: &MergedPr<'_>) -> Result<MergeRecorded, MergeUnrecorded> {
    let approval = merged.approval;
    let card = approval.card;
    let room = her_room(airc, approval.room)
        .await
        .map_err(|error| MergeUnrecorded::Read { room: approval.room, error })?
        .ok_or(MergeUnrecorded::RoomNotHers { room: approval.room })?;
    let card_id = WorkCardId::from_uuid(card);
    let _lifecycle = tokio::task::spawn_blocking(move || airc_lib::work_worktree::lifecycle_lock(card_id))
        .await
        .map_err(|joined| MergeUnrecorded::Lock { card, why: joined.to_string() })?
        .map_err(|why| MergeUnrecorded::Lock { card, why })?;
    let board = airc.work_board_in(&room).await.map_err(|error| MergeUnrecorded::Read { room: approval.room, error })?;
    let on_board = board.card(card_id).ok_or(MergeUnrecorded::NotOnBoard { card, room: approval.room })?;
    let Some(pull_request) = as_approved(on_board, merged)? else {
        return Ok(MergeRecorded::AlreadyRecorded);
    };
    airc.mark_pull_request_merged_in(&room, MarkPullRequestMerged { card_id, pull_request, merged_at_ms: merged.at_ms })
        .await
        .map_err(MergeUnrecorded::Publish)?;
    wrote(&room).await;
    Ok(MergeRecorded::Recorded)
}
