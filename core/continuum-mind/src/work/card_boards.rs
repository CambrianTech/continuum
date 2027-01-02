//! The caller's airc identity, lent to the hands' merge gate: the boards she reads (every room her identity is
//! subscribed to, through her board index, each with its room) and the board's own merge record, asked as her. The
//! hands cannot hold her identity (it lives here, in the roster), so boot binds this into the code module's state.
//! What a merge means for a card is the board's (`airc_lib::Airc::record_approved_merge`); nothing here judges it.

use std::sync::Arc;

use airc_lib::{Airc, ApprovedMerge, MergeRecorded};
use continuum_hands::commands::code::github::card_verdict::{BoardsUnread, CardBoards, CardHolder, MergeUnrecorded, ScopedBoard};
use continuum_hands::commands::code::github::pr_merge::CodeGithubPrMerge;

use crate::persona::operator_peer::persona_runtime;
use crate::persona::work_board::her_boards::{self, boards, scoped_board_held_by, wrote_card};
use crate::persona::PersonaAircRuntimeRegistry;
use crate::sdk_codegen::{ActionCommand, Ctx};

/// The caller as her airc identity: a resident as herself, an agent session as its self-peer, a caller-less session
/// as the operator (the one resolver, `operator_peer::acting_runtime`).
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
        let read = boards(&airc).await.map_err(BoardsUnread::Board)?;
        Ok(read.into_iter().map(|scoped| ScopedBoard { room: scoped.room, board: scoped.board }).collect())
    }

    async fn record_merged(&self, ctx: &Ctx, merge: &ApprovedMerge) -> Result<MergeRecorded, MergeUnrecorded> {
        let airc = caller(ctx)?;
        let recorded = airc.record_approved_merge(merge).await?;
        if matches!(recorded, MergeRecorded::Published { .. }) {
            wrote_card(&airc, merge.card_id).await; // her board index shows her write before its event arrives
        }
        Ok(recorded)
    }

    async fn holding(&self, ctx: &Ctx, card: uuid::Uuid) -> Result<Option<uuid::Uuid>, BoardsUnread> {
        let airc = caller(ctx)?;
        // the one source of her held work (owner is her, lease live, not settled), read now
        let held = scoped_board_held_by(&airc).await.map_err(BoardsUnread::Board)?;
        Ok(held.iter().find(|(_, hers)| hers.card_id.as_uuid() == card).and_then(|(_, hers)| hers.claim_id).map(|claim| claim.as_uuid()))
    }

    async fn holder(&self, ctx: &Ctx, card: uuid::Uuid) -> Result<CardHolder, BoardsUnread> {
        let airc = caller(ctx)?;
        // a board that could not be read and a card no board of hers carries are both unknown, never vacant
        let Some((_, found)) = her_boards::card(&airc, airc_work::WorkCardId::from_uuid(card)).await else { return Err(BoardsUnread::NoSuchCard(card)) };
        Ok(match crate::cognition::card_holder::live_claim(&found, continuum_base::time::EpochMs::now().millis()) {
            None => CardHolder::Vacant,
            // a mind of this node acts as an airc identity whose id is her own (`roster_snapshot`)
            Some((who, claim)) => CardHolder::By { who, claim, resident: PersonaAircRuntimeRegistry::try_global().is_some_and(|roster| roster.get(who).is_some()) },
        })
    }
}
