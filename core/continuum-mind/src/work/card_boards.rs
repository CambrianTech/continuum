//! The boards a caller reads, for the hands' merge gate: every room her airc identity is subscribed
//! to, through her board index. The hands cannot hold her identity (it lives here, in the roster),
//! so boot binds this reader into the code module's state, and `code/github/pr-merge` asks it for
//! the cards that may link a pull request before it merges one (card 5a94e88e).

use std::sync::Arc;

use airc_lib::{Airc, MarkPullRequestMerged, WorkCardId};
use airc_work::CardState;
use airc_work::BoardSnapshot;
use continuum_hands::commands::code::github::card_verdict::{BoardsUnread, CardBoards, MergeRecorded, MergeUnrecorded, MergedPr};
use continuum_hands::commands::code::github::pr_merge::CodeGithubPrMerge;

use crate::persona::operator_peer::persona_runtime;
use crate::persona::work_board::her_boards::{boards, card, wrote};
use crate::persona::PersonaAircRuntimeRegistry;
use crate::sdk_codegen::{ActionCommand, Ctx};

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
    async fn boards(&self, ctx: &Ctx) -> Result<Vec<Arc<BoardSnapshot>>, BoardsUnread> {
        boards(&caller(ctx)?).await.map_err(BoardsUnread::Board)
    }

    /// The merge fact, published as the caller in the room whose board carries the card, read back before it returns
    /// so her next look sees the card merged.
    async fn record_merged(&self, ctx: &Ctx, merged: &MergedPr<'_>) -> Result<MergeRecorded, MergeUnrecorded> {
        let airc = caller(ctx)?;
        let card_id = WorkCardId::from_uuid(merged.card);
        let (room, on_board) = card(&airc, card_id).await.ok_or(MergeUnrecorded::NotOnHerBoards { card: merged.card })?;
        if on_board.state == CardState::Merged {
            return Ok(MergeRecorded::AlreadyRecorded);
        }
        let unlinked = || MergeUnrecorded::Unlinked { card: merged.card, repo: merged.repo.to_owned(), number: merged.number };
        let pull_request = on_board
            .pull_request
            .filter(|pr| pr.number == merged.number && pr.repo.as_str().eq_ignore_ascii_case(merged.repo))
            .ok_or_else(unlinked)?;
        airc.mark_pull_request_merged_in(&room, MarkPullRequestMerged { card_id, pull_request, merged_at_ms: merged.at_ms })
            .await
            .map_err(MergeUnrecorded::Publish)?;
        wrote(&room).await;
        Ok(MergeRecorded::Recorded)
    }
}
