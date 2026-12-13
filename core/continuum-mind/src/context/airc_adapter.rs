//! `AircHandleAdapter` — bridges `Arc<airc_lib::Airc>` into the
//! substrate's `dyn AircCitizen + dyn AircTranscriptReader` surface.
//!
//! `PersonaAircRuntime` carries persona-specific lifecycle state
//! (default_room, source, inbound_handle) and impls `AircCitizen` ON
//! ITSELF. Every non-persona kind (Agent — Claude / Codex / Gemini /
//! etc., future Jtag, Human, Web) needs the same `Arc<Airc>` →
//! `dyn AircCitizen` shape WITHOUT those persona-specific fields.
//!
//! Slice 3 (PR #1524) introduced this adapter as a private inner
//! struct in `context/claude.rs`. Slice 4 lifts it to a shared
//! module so every non-persona kind reuses one impl per CLAUDE.md
//! outlier discipline.

use std::sync::Arc;

use airc_core::EventId;
use airc_lib::{Airc, AircError};
use async_trait::async_trait;
use uuid::Uuid;

use crate::persona::airc_citizen::AircCitizen;
use crate::cognition::conversation::transcript_reader::AircTranscriptReader;

/// Wraps an `Arc<airc_lib::Airc>` so it can be handed to substrate
/// surfaces expecting `Arc<dyn AircCitizen>`. Stateless; delegates
/// every call directly.
pub struct AircHandleAdapter {
    inner: Arc<Airc>,
}

impl AircHandleAdapter {
    pub fn new(inner: Arc<Airc>) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl AircTranscriptReader for AircHandleAdapter {
    async fn page_recent(&self, limit: usize) -> Result<Vec<airc_lib::TranscriptEvent>, AircError> {
        // Route through the ONE kinds-filtered impl on `airc_lib::Airc`
        // (persona/airc_source.rs, #297) — never the raw inherent page.
        crate::cognition::conversation::transcript_reader::AircTranscriptReader::page_recent(&*self.inner, limit).await
    }

    async fn page_recent_in(
        &self,
        room: Option<airc_core::RoomId>,
        limit: usize,
    ) -> Result<Vec<airc_lib::TranscriptEvent>, AircError> {
        // Explicit forward (#367) — the #262 lesson lives in this file:
        // a silently-inherited trait default is how regressions ship.
        crate::cognition::conversation::transcript_reader::AircTranscriptReader::page_recent_in(&*self.inner, room, limit)
            .await
    }
}

#[async_trait]
impl crate::persona::room_roster_source::AircRosterReader for AircHandleAdapter {
    fn self_peer_id(&self) -> airc_core::PeerId {
        self.inner.peer_id()
    }

    async fn room_roster(
        &self,
        within: std::time::Duration,
        window: usize,
        room: Option<uuid::Uuid>,
    ) -> Result<Vec<airc_lib::RoomMember>, AircError> {
        crate::persona::room_roster_source::AircRosterReader::room_roster(
            self.inner.as_ref(),
            within,
            window,
            room,
        )
        .await
    }

    // #262: forward the CARDS read to the real airc identity join. Without
    // this override the adapter silently inherits the trait's identity-less
    // default and every roster name regresses to the provisional peer label
    // (glass-boxed live 2026-07-30 — the whole room went `peer-xxxx` for one
    // deploy cycle).
    async fn room_roster_cards(
        &self,
        within: std::time::Duration,
        window: usize,
        room: Option<uuid::Uuid>,
    ) -> Result<Vec<airc_lib::RoomMemberCard>, AircError> {
        crate::persona::room_roster_source::AircRosterReader::room_roster_cards(
            self.inner.as_ref(),
            within,
            window,
            room,
        )
        .await
    }
}

#[async_trait]
impl crate::persona::room_doctrine_source::AircDoctrineReader for AircHandleAdapter {
    async fn room_doctrine(
        &self,
        room: Option<uuid::Uuid>,
    ) -> Result<Option<airc_core::doctrine::RoomDoctrinePublished>, AircError> {
        crate::persona::room_doctrine_source::AircDoctrineReader::room_doctrine(
            self.inner.as_ref(),
            room,
        )
        .await
    }
}

#[async_trait]
impl crate::persona::wall_source::WallReader for AircHandleAdapter {
    async fn wall_posts(
        &self,
        room: Option<uuid::Uuid>,
    ) -> Result<Vec<airc_core::doctrine::WallPostPublished>, AircError> {
        // Whole board (all categories); the source filters/labels per post.
        // UFCS: route through the TRAIT impl so a bound room takes the
        // room_by_channel -> wall_posts_in path. `self.inner.wall_posts(..)`
        // would bind to Airc's INHERENT method, whose argument is a category
        // filter, silently discarding the room.
        <airc_lib::Airc as crate::persona::wall_source::WallReader>::wall_posts(
            self.inner.as_ref(),
            room,
        )
        .await
    }

    /// The same board read the `Airc` impl answers (UFCS, for the reason above).
    async fn card_labels(&self, room: Option<uuid::Uuid>) -> Option<crate::persona::wall_source::CardLabels> {
        <airc_lib::Airc as crate::persona::wall_source::WallReader>::card_labels(self.inner.as_ref(), room).await
    }
}

#[async_trait]
impl crate::persona::held_work::AircWorkReader for AircHandleAdapter {
    async fn active_claims(&self) -> Result<Vec<airc_lib::WorkCard>, AircError> {
        let status = self
            .inner
            .work_roster_status(airc_lib::WorkRosterQuery::default())
            .await?;
        let me = self.inner.peer_id();
        Ok(status
            .rows
            .into_iter()
            .find(|r| r.peer == me)
            .map(|r| r.active_claims)
            .unwrap_or_default()) // the roster has no row for her: she holds no claims, the fact rather than a guess
    }

    async fn boards(&self) -> Result<Vec<std::sync::Arc<airc_work::BoardSnapshot>>, AircError> {
        crate::persona::work_board::board_index::boards(self.inner.as_ref()).await
    }
}

#[async_trait]
impl crate::persona::room_board_source::RoomBoardReader for AircHandleAdapter {
    /// The current room's WHOLE work board — delegates to the inner airc
    /// handle's single board fold (same read the desktop-app kanban projector
    /// makes).
    async fn work_board(
        &self,
        room: Option<uuid::Uuid>,
    ) -> Result<airc_work::BoardSnapshot, AircError> {
        crate::persona::room_board_source::RoomBoardReader::work_board(self.inner.as_ref(), room)
            .await
    }

    /// Delegates to the inner airc handle's alias store — the same durable
    /// lookup the operator CLI uses, so a card holder reads as a person here
    /// too. Delegation, never a "no names" stub: an adapter that quietly
    /// dropped resolution would restore the hex-only board this exists to fix.
    async fn peer_names(
        &self,
        peers: &[airc_core::PeerId],
    ) -> std::collections::HashMap<airc_core::PeerId, String> {
        crate::persona::room_board_source::RoomBoardReader::peer_names(self.inner.as_ref(), peers)
            .await
    }
}

#[async_trait]
impl AircCitizen for AircHandleAdapter {
    fn agent_name(&self) -> &str {
        self.inner.agent_name()
    }

    fn peer_id(&self) -> Uuid {
        self.inner.peer_id().as_uuid()
    }

    async fn subscribe_all_rooms(&self) -> Result<airc_lib::FilteredEventStream, AircError> {
        crate::routing::airc_subscription::subscribe_every_room(&self.inner).await
    }

    async fn subscribed_tip(&self) -> Result<Option<u64>, AircError> {
        Ok(self.inner.latest_subscribed_cursor().await?.map(|cursor| cursor.lamport))
    }

    async fn say_in(&self, room_id: Uuid, text: &str) -> Result<EventId, AircError> {
        crate::persona::airc_citizen::publish_line_in_room(&self.inner, room_id, continuum_airc_protocol::LineKind::Spoken, text).await
    }

    async fn standing(&self) -> Result<crate::persona::work_board::board_index::Standing, AircError> {
        crate::persona::work_board::board_index::standing(&self.inner).await
    }

    async fn held_cards(&self) -> Result<Vec<(Uuid, airc_lib::WorkCard)>, AircError> {
        Ok(crate::persona::work_board::board_index::scoped_board_held_by(&self.inner)
            .await?
            .into_iter()
            .map(|(room, card)| (room.channel.as_uuid(), card))
            .collect())
    }
}
