//! `AircCitizen` — the substrate's universal handle on any actor's
//! airc presence.
//!
//! ## Why this trait exists
//!
//! Pre-slice-13.5 the substrate held the persona's airc handle as
//! `Arc<PersonaAircRuntime>` everywhere. That was honest for production
//! but it forced tests + the supervisor's intermediate seams to carry
//! `Option<Arc<PersonaAircRuntime>>` because constructing a real
//! `PersonaAircRuntime` requires standing up the airc daemon.
//!
//! Per Joel 2026-06-02: "Or base user with airc props… or airc struct
//! even better inside it. As property. Token identity stuff. Maybe dot
//! identity." Per [[personas-are-citizens-airc-is-identity-provider]]:
//! every actor (persona, human, browser) IS an airc citizen. The
//! substrate's calling convention should reflect that with a trait —
//! not a concrete runtime type — because the citizen abstraction
//! transcends "which actor type".
//!
//! `AircCitizen` is that trait. Production implementations
//! ([`PersonaAircRuntime`](super::airc_runtime::PersonaAircRuntime))
//! delegate to the live airc daemon; test fixtures
//! ([`StubAircCitizen`]) hold an in-memory state machine. The
//! [`PersonaContext`](super::supervisor::PersonaContext) field that
//! used to be `Option<Arc<PersonaAircRuntime>>` is now
//! `Arc<dyn AircCitizen>` — no Option, no `.expect("None is test-only")`.
//!
//! This is the first concrete step toward task #142's BaseUser
//! hierarchy. When BaseUser lands, `AircCitizen` is the airc-side
//! interface every BaseUser variant carries; the persona variant adds
//! cognition/genome on top, the human variant adds WebAuthn/session.
//!
//! ## Surface (minimum viable)
//!
//! The trait surfaces only what real consumers call:
//!
//! - `peer_id()` — the airc-side identity (used for self-filtering
//!   in the conversation projection + for tracing spans).
//! - `subscribe()` — open a live event stream on the citizen's room.
//! - `say(text)` — publish a text message under the citizen's
//!   identity in her default room.
//!
//! Plus [`AircTranscriptReader`] as supertrait — every citizen can
//! page recent transcript events, which is what the RAG layer needs.
//! Rust 1.86+ stabilized trait_upcasting so `Arc<dyn AircCitizen>`
//! coerces directly to `Arc<dyn AircTranscriptReader>` at the use
//! site; no helper method, no double indirection.
//!
//! ## What's NOT on the trait
//!
//! `agent_name`, `home`, `default_room`, `persona_id`, `source` —
//! these are persona-substrate metadata, not airc-citizen surface.
//! They live on [`PersonaInstanceInfo`](crate::persona::instance_manager::PersonaInstanceInfo)
//! and on `PersonaContext.identity`. The substrate carries metadata
//! via the identity struct; AircCitizen carries the *live handle*.
//! Two concerns, two types.

use crate::cognition::conversation::transcript_reader::AircTranscriptReader;
use airc_lib::{AircError, EventId, FilteredEventStream};
use async_trait::async_trait;
use uuid::Uuid;

/// The substrate's universal airc handle. Implemented by
/// [`PersonaAircRuntime`](super::airc_runtime::PersonaAircRuntime) for
/// production and by [`StubAircCitizen`] for tests; future BaseUser
/// variants (human, browser) impl it via their own airc-lib wrappers.
///
/// `AircCitizen: AircTranscriptReader + AircRosterReader` — every
/// citizen can page her own transcript history AND read who else is
/// present in her room (airc `active_agents`). Rust 1.86+
/// trait_upcasting means `Arc<dyn AircCitizen>` coerces directly to
/// `Arc<dyn AircTranscriptReader>` or `Arc<dyn AircRosterReader>`; no
/// explicit conversion needed. The roster reader is what grounds a
/// persona in who is present (and who is NOT itself) — see
/// docs/grid/AIRC-NATIVE-IDENTITY-ROOMS-SECURITY.md §5.
#[async_trait]
pub trait AircCitizen:
    AircTranscriptReader
    + crate::persona::room_roster_source::AircRosterReader
    + crate::persona::room_doctrine_source::AircDoctrineReader
    + crate::persona::held_work::AircWorkReader
    + crate::persona::wall_source::WallReader
    + crate::persona::room_board_source::RoomBoardReader
{
    /// Take ownership of a task whose life must end with this citizen's (an
    /// invalidator holding daemon streams, a watcher). The default ABORTS it at
    /// once — a citizen that cannot own tasks must not leave them running.
    fn own_task(&self, handle: tokio::task::JoinHandle<()>) {
        handle.abort();
    }

    /// The airc-side peer identity (Ed25519 pubkey, formatted as Uuid).
    /// Cognition uses this for self-loop filtering; the supervisor uses
    /// it as part of the persona's tracing span.
    fn peer_id(&self) -> Uuid;

    /// How a line addresses her (`PersonaIdentity::mentions`): her airc agent name, owned by her
    /// runtime, so her senses never look her up in a process-wide registry.
    fn agent_name(&self) -> &str;

    /// Open a live event stream over EVERY room this citizen is
    /// subscribed to — deliberately NOT narrowed to her default.
    ///
    /// This is the substrate's ONE perception surface, and it is the
    /// non-narrowing one on purpose. airc-lib ships both shapes:
    /// `Airc::subscribe()` silently narrows to `current_room()` (a
    /// single channel), while `subscribe_subscribed_filtered()` is
    /// documented as *"the monitor/hook surface: no hidden narrowing
    /// to current room"*. Continuum called the narrowing one
    /// everywhere and the widening one nowhere.
    ///
    /// Measured 2026-08-08 on BigMama AND M5, the same shape on both:
    /// every citizen scope was subscribed to exactly ONE room while
    /// the operator scope held several (BigMama: citizens in
    /// `cambriantech`, operator in `cambriantech` + `general`; M5:
    /// citizens in `general`, operator across five). Same socket, one
    /// daemon — M5 falsified the scope/fan-out theories directly. So
    /// every operator message sent to any other room was dropped by
    /// the daemon's own `Filter::channel`, correctly, and a persona
    /// who was addressed all evening never perceived a word of it.
    /// Citizens heard EACH OTHER precisely because they shared one
    /// room, which is what made the failure look like inattention
    /// rather than a wire that structurally could not reach them.
    ///
    /// The stream yields every event the citizen sees — including her
    /// own echoes; consumers self-filter via `peer_id()`. Used by
    /// [`AircPersonaConversation::next_message`](super::airc_persona_conversation::AircPersonaConversation)
    /// to drive the service loop.
    async fn subscribe_all_rooms(&self) -> Result<FilteredEventStream, AircError>;

    /// Watch receiver whose value increments whenever this citizen's room
    /// membership changes at runtime (a join or leave after spawn) — the perception
    /// stream's rebuild cue (P0 20b44763). airc-lib's
    /// `subscribe_subscribed_filtered` snapshots the subscribed-channel
    /// list ONCE at subscribe time, so a room joined later (benchmark
    /// dispatch moving assignees into a fresh run room) never enters an
    /// existing stream — the run room is born deaf. Consumers select on
    /// this beside the stream and re-open it (via
    /// [`subscribe_all_rooms`](Self::subscribe_all_rooms)) when the epoch
    /// moves. The sibling of the 2026-08-08 narrowing bug documented on
    /// `subscribe_all_rooms` above: that one snapshotted the WRONG SET,
    /// this one snapshots the right set at the WRONG TIME.
    ///
    /// Default: a receiver whose sender is already dropped — membership
    /// never changes for stubs/fixtures. Consumers MUST treat a closed
    /// channel as "never fires" (park on `pending()`), never as an event,
    /// or a stub conversation would busy-loop on `changed() == Err`.
    fn membership_epoch(&self) -> tokio::sync::watch::Receiver<u64> {
        tokio::sync::watch::channel(0u64).1
    }

    /// Publish a text message under the citizen's identity INTO A
    /// SPECIFIC ROOM — normally the room the turn being answered
    /// arrived in ([`IncomingMessage::room_id`](crate::cognition::conversation::IncomingMessage),
    /// already carried since A.6).
    ///
    /// Answering is room-targeted for the same reason perception is
    /// non-narrowing, and the two are one fix, not two: widening
    /// perception while replies still went to `current_room()` would
    /// let a persona hear a question in one room and answer it in
    /// another — a strictly worse failure than silence, because it
    /// looks like a non-sequitur rather than a missing wire.
    ///
    /// `room_id` of `Uuid::nil()` means the source predates room
    /// stamping (scripted / test conversations, per the documented
    /// `IncomingMessage::room_id` contract) and routes to the
    /// citizen's default room. That is the existing typed contract
    /// being honoured, not a fallback for an unroutable id: a real
    /// wire event always carries its room, and a NAMED room that
    /// cannot be resolved fails loud out of airc-lib rather than
    /// quietly landing somewhere else.
    ///
    /// Returns the daemon-assigned event id so callers can correlate
    /// with the subscribe stream's echo (not required today, but the
    /// wire shape preserves it).
    async fn say_in(&self, room_id: Uuid, text: &str) -> Result<EventId, AircError>;

    /// #170: publish ONE ephemeral streaming token chunk (typing-indicator
    /// class, NOT durable transcript) via airc-lib's `publish_stream_chunk`.
    /// The settled utterance is still published once via [`say`](Self::say);
    /// these chunks let subscribers (positron / TTS / avatar) render the answer
    /// progressively as it decodes (#169 proved the token rail; this makes it
    /// VISIBLE). Default no-op — only the production runtime streams; scripted /
    /// stub citizens don't. Returns `Ok(())` (the event id isn't needed by the
    /// forwarder).
    async fn publish_stream_chunk(&self, _chunk: &airc_lib::StreamChunk) -> Result<(), AircError> {
        Ok(())
    }


    /// The rooms this citizen is RESIDENT in (her durable subscription set). This is
    /// the pull-eligibility source: a card is content of the room it was posted in,
    /// and a resident may pull it — never a dispatch-time team or assignee list.
    /// Default is an empty set (a citizen standing nowhere pulls nothing), which is
    /// honest for read-only stand-ins; the production runtime reads airc.
    async fn subscribed_rooms(&self) -> Result<Vec<Uuid>, AircError> {
        Ok(Vec::new())
    }

    /// One membership snapshot for attention and channel grants. Citizens
    /// without room names identify their activities by the durable id.
    async fn subscribed_activities(&self) -> Result<Vec<(Uuid, String)>, AircError> {
        Ok(self.subscribed_rooms().await?.into_iter().map(|id| (id, id.to_string())).collect())
    }

    /// The newest lamport across her subscribed rooms, from the transcript's tip index (O(1) per
    /// room on the daemon), `None` when they hold no events. No default: a stand-in states what
    /// its rooms hold, so a conversation's attach cutoff is never invented.
    async fn subscribed_tip(&self) -> Result<Option<u64>, AircError>;

    /// The cards she HOLDS, each with the room whose board carries it. Production reads
    /// her board index (`work_board::her_boards`), so the self-tick learns her focus room
    /// without walking a single board while nothing changed. No default: a citizen that
    /// answered "none" by default would read idle while holding work.
    async fn held_cards(&self) -> Result<Vec<(Uuid, airc_lib::WorkCard)>, AircError>;

    /// Her standing board when she joins (`her_boards::Standing`): her cards, Review included,
    /// and the open review cards in her rooms. Seeds her senses; they keep it from what she hears after.
    async fn standing(&self) -> Result<crate::persona::work_board::her_boards::Standing, AircError>;
}

/// Where a reply for `room_id` should be published — the ONE place
/// that decision is made, extracted so it can be asserted without an
/// airc daemon.
///
/// Nil = the documented "source predates room stamping" contract
/// (scripted / test conversations) → her default room. A real wire
/// turn always carries its room.
///
/// Everything else routes by the channel id itself: `RoomByName`
/// resolves a channel NAME *or* the channel id a caller already holds,
/// and refuses to auto-join. That refusal is the safety property —
/// answering can never silently change which rooms she belongs to, and
/// a room she cannot address fails loud instead of the reply landing
/// somewhere she was never spoken to.
/// A presence heartbeat (`airc.heartbeat.kind` header) — never a room turn.
/// The receive-side twin of the subscribe-time exclusion the daemon inverted;
/// consumers skip these BEFORE paying for a decode.
pub(crate) fn is_heartbeat(event: &airc_core::TranscriptEvent) -> bool {
    event.headers.get(airc_lib::HEADER_HEARTBEAT_KIND).is_some()
}

pub fn publish_target_for(room_id: Uuid) -> airc_lib::PublishTarget {
    if room_id.is_nil() {
        airc_lib::PublishTarget::CurrentRoom
    } else {
        airc_lib::PublishTarget::RoomByName(room_id.to_string())
    }
}

/// THE implementation of [`AircCitizen::say_in`] over a raw airc
/// handle. Same reason as `routing::airc_subscription::subscribe_every_room`: the nil-room
/// contract and the no-auto-join publish target are decided once.
/// `line` is what the publisher says the line IS, required of every caller: a spoken line is a Message, a receipt an
/// Event carrying its class, so every reader (a mind's wake, airc's hooks and unread counts) routes it without
/// reading its text.
pub async fn publish_line_in_room(
    airc: &airc_lib::Airc,
    room_id: Uuid,
    line: continuum_airc_protocol::LineKind,
    text: &str,
) -> Result<EventId, AircError> {
    let kind = match line {
        continuum_airc_protocol::LineKind::Spoken => airc_protocol::FrameKind::Message,
        continuum_airc_protocol::LineKind::Receipt => airc_protocol::FrameKind::Event,
    };
    airc.publish(publish_target_for(room_id), kind, airc_core::Body::text(text), line.headers())
        .await
        .map(|receipt| receipt.event_id)
}

/// A node's telemetry line into a room: an Event frame (never the conversational Message plane)
/// carrying [`continuum_airc_protocol::NODE_TELEMETRY_BODY_HINT`], so inbound classification routes
/// it away from every mind's perception by its header alone. Operators still read it in the room.
pub async fn publish_telemetry_in_room(
    airc: &airc_lib::Airc,
    room_id: Uuid,
    text: &str,
) -> Result<EventId, AircError> {
    let headers = airc_core::Headers::from([(
        continuum_airc_protocol::HEADER_CONTINUUM_BODY_HINT.to_string(),
        continuum_airc_protocol::NODE_TELEMETRY_BODY_HINT.to_string(),
    )]);
    airc.publish(publish_target_for(room_id), airc_protocol::FrameKind::Event, airc_core::Body::text(text), headers)
        .await
        .map(|receipt| receipt.event_id)
}

/// Resolve the channel NAME for `room_id` from ANY runtime in this process
/// that already subscribes to it — the core hosts every citizen runtime, so a
/// room at least one citizen belongs to is always nameable, even though the
/// channel-id → name mapping is one-way (ids are hashes of names).
///
/// Exists for the operator/agent JOIN-ON-SEND heal (chat/send): after the
/// 2026-09-01 reboot marathon, the self-peers' scopes had no subscription to
/// rooms the citizens lived in, so every CLI send stored + live-fed but the
/// daemon say was refused — the operator asked questions into a void, and
/// join-by-uuid is structurally impossible from outside. Failure-path only
/// (one subscription-set read per runtime, and only after a refused publish),
/// so it costs the hot path nothing.
pub async fn room_name_by_id(room_id: Uuid) -> Option<String> {
    let reg = crate::persona::PersonaAircRuntimeRegistry::try_global()?;
    let runtimes: Vec<_> = reg.iter().collect();
    for rt in runtimes {
        if let Ok(set) = rt.airc().subscription_set().await {
            if let Some(sub) = set.all().find(|s| s.as_room().channel.as_uuid() == room_id) {
                return Some(sub.name.to_string());
            }
        }
    }
    None
}

/// Test fixture implementing [`AircCitizen`] without standing up the
/// airc daemon. Holds the peer_id the test wants to project; subscribe
/// and say resolve to errors (the service-loop tests don't drive
/// either path — they use [`StubConversation`](super::service_loop)
/// instead). `page_recent` returns empty so RAG runs through cleanly.
///
/// This is the substrate's answer to "why was runtime an Option" —
/// instead of leaking the Option into production, tests get a typed
/// stub that satisfies the same interface. Per [[no-fallbacks-ever]]
/// — no Option, no expect, no silent substitution.
pub struct StubAircCitizen {
    peer_id: Uuid,
    /// Rooms the stub reports as resident in (see [`AircCitizen::subscribed_rooms`]).
    rooms: Vec<Uuid>,
    /// Cards this stub reports as its active claims — empty by default. A test
    /// that exercises the held-work path seeds one so `active_claims()` returns
    /// held work (the held-work gate fires only on a Claimed/InProgress card).
    held: Vec<airc_lib::WorkCard>,
    boards: std::collections::HashMap<Uuid, Vec<airc_lib::WorkCard>>,
    /// Whole boards for her held-work read (`AircWorkReader::boards`): none by default.
    board_snapshots: Vec<crate::persona::held_work::ScopedBoard>,
    /// `subscribed_rooms` failures to inject before succeeding (card 55b808b7 tests): each
    /// call pops the next error; empty = no injection. A daemon that is STARTING answers with
    /// `AircError::DaemonClient(ClientError::Timeout)` — prime fails THAT attempt at once, and
    /// the seat's named backoff re-draws her when its deadline lands.
    subscribed_rooms_errors: std::sync::Mutex<Vec<AircError>>,
}

impl StubAircCitizen {
    /// Build a stub with the given peer_id. Tests usually want this to
    /// match the `PersonaInstanceInfo::peer_id` on the same hosted
    /// persona so cognition's self-filter behaves consistently.
    pub fn new(peer_id: Uuid) -> Self {
        Self {
            peer_id,
            rooms: Vec::new(),
            held: Vec::new(),
            boards: std::collections::HashMap::new(),
            board_snapshots: Vec::new(),
            subscribed_rooms_errors: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Seed the cards this stub reports as active claims — so the held-work
    /// gate sees held work.
    pub fn with_claims(mut self, cards: Vec<airc_lib::WorkCard>) -> Self {
        self.held = cards;
        self
    }

    /// Seed the whole boards her held-work read sees (her send-backs, card 7f8c248e).
    pub fn with_board_snapshots(mut self, boards: Vec<crate::persona::held_work::ScopedBoard>) -> Self {
        self.board_snapshots = boards;
        self
    }

    /// Stand this stub in `rooms` — what [`AircCitizen::subscribed_rooms`] reports.
    pub fn with_rooms(mut self, rooms: Vec<Uuid>) -> Self {
        self.rooms = rooms;
        self
    }

    /// Seed a subscribed board without changing which cards the citizen holds.
    pub fn with_board(mut self, room: Uuid, cards: Vec<airc_lib::WorkCard>) -> Self {
        self.boards.insert(room, cards);
        self
    }

    /// Fail the first `errors` `subscribed_rooms` calls with these errors, in order — then
    /// answer normally (card 55b808b7): a daemon that is starting times out RPCs before it
    /// answers them. Prime fails such an attempt at once; the retry is the supervisor's seat
    /// backoff, not a clock inside this stub. Tests inject `DaemonClient(ClientError::Timeout)`
    /// for the starting-daemon shape. The argument iterates rather than arriving as an owned Vec:
    /// this knob exists solely for tests, and no census of production or test shapes should
    /// carry a builder that demands one buffer.
    #[cfg(test)] // a test-only fixture knob — nothing in a production build ever calls it
    pub fn with_subscribed_rooms_errors(mut self, errors: impl IntoIterator<Item = AircError>) -> Self {
        self.subscribed_rooms_errors = std::sync::Mutex::new(errors.into_iter().collect());
        self
    }

    /// Convenience: a `runtime_lookup` closure for
    /// `materialize_adapters` that returns a fresh stub for every
    /// persona_id queried. Substrate-level helper per
    /// [[test-fixtures-are-system-primitives]] — every supervisor
    /// test that exercises materialize_adapters without a real airc
    /// daemon leases this closure shape.
    pub fn fresh_lookup() -> impl Fn(Uuid) -> Option<std::sync::Arc<dyn AircCitizen>> + Clone {
        |_pid| {
            Some(std::sync::Arc::new(Self::new(Uuid::new_v4())) as std::sync::Arc<dyn AircCitizen>)
        }
    }
}

#[async_trait]
impl AircTranscriptReader for StubAircCitizen {
    async fn page_recent(
        &self,
        _limit: usize,
    ) -> Result<Vec<airc_lib::TranscriptEvent>, AircError> {
        Ok(vec![])
    }
}

#[async_trait]
impl crate::persona::room_roster_source::AircRosterReader for StubAircCitizen {
    fn self_peer_id(&self) -> airc_core::PeerId {
        airc_core::PeerId::from_uuid(self.peer_id)
    }

    async fn room_roster(
        &self,
        _within: std::time::Duration,
        _window: usize,
        _room: Option<uuid::Uuid>,
    ) -> Result<Vec<airc_lib::RoomMember>, AircError> {
        // No daemon in tests → no presence. RAG runs through cleanly
        // with an empty roster (no [Present in this room] block).
        Ok(vec![])
    }
}

#[async_trait]
impl crate::persona::room_doctrine_source::AircDoctrineReader for StubAircCitizen {
    async fn room_doctrine(
        &self,
        _room: Option<uuid::Uuid>,
    ) -> Result<Option<airc_core::doctrine::RoomDoctrinePublished>, AircError> {
        // No daemon in tests → no published doctrine. Cognition runs
        // through cleanly with no [Room operating doctrine] block.
        Ok(None)
    }
}

#[async_trait]
impl crate::persona::held_work::AircWorkReader for StubAircCitizen {
    async fn active_claims(&self) -> Result<Vec<airc_lib::WorkCard>, AircError> {
        // Default: no daemon → no claimed work. A test may seed `with_claims` to
        // exercise the held-work path.
        Ok(self.held.clone())
    }

    async fn boards(&self) -> Result<Vec<crate::persona::held_work::ScopedBoard>, AircError> {
        Ok(self.board_snapshots.clone())
    }
}

#[async_trait]
impl crate::persona::wall_source::WallReader for StubAircCitizen {
    async fn wall_posts(
        &self,
        _room: Option<uuid::Uuid>,
    ) -> Result<Vec<airc_core::doctrine::WallPostPublished>, AircError> {
        // No daemon in tests → no pinned wall posts. Cognition runs through
        // cleanly with no [room-wall] grounding block.
        Ok(vec![])
    }

    /// The same board this stub's `work_board` serves: a seeded room's cards, and an
    /// unseeded room as an empty (read) board, so the stub's two views of the board agree.
    async fn card_labels(&self, room: Option<uuid::Uuid>) -> Option<crate::persona::wall_source::CardLabels> {
        let cards = room.and_then(|id| self.boards.get(&id)).cloned().unwrap_or_default(); // an unseeded room is an empty board, as in work_board
        Some(cards.iter().map(|c| (c.card_id.as_uuid(), (c.title.clone(), c.state))).collect())
    }
}

#[async_trait]
impl crate::persona::room_board_source::RoomBoardReader for StubAircCitizen {
    async fn work_board(
        &self,
        room: Option<uuid::Uuid>,
    ) -> Result<airc_work::BoardSnapshot, AircError> {
        // No daemon in tests → an empty board. Cognition runs through cleanly
        // with no [room-kanban] grounding block.
        Ok(airc_work::BoardSnapshot {
            submission_reviews: Vec::new(),
            cards: room.and_then(|id| self.boards.get(&id)).cloned().unwrap_or_default(), // This stub models an unseeded room as an empty board.
            lanes: Vec::new(),
            workspaces: Vec::new(),
            repo_tracking: Vec::new(),
            pull_requests: Vec::new(),
            manager_hats: Vec::new(),
            agent_availability: Vec::new(),
            hygiene_reports: Vec::new(),
        })
    }

    /// No daemon in tests → no alias store. The board is empty here anyway, so
    /// there is nothing to name; an owner that did appear would render as its
    /// short id, which is honest and still addressable.
    async fn peer_names(
        &self,
        _peers: &[airc_core::PeerId],
    ) -> std::collections::HashMap<airc_core::PeerId, String> {
        std::collections::HashMap::new()
    }
}

#[async_trait]
impl AircCitizen for StubAircCitizen {
    fn agent_name(&self) -> &str {
        "stub-citizen"
    }

    fn peer_id(&self) -> Uuid {
        self.peer_id
    }

    async fn subscribe_all_rooms(&self) -> Result<FilteredEventStream, AircError> {
        // This USED to `unreachable!()` on the premise that nothing drives the
        // stub's subscribe — true when it was written, false since #398 slice 3
        // (bf11a66a7) gave `PersonaSupervisor::materialize` a subscribe call to
        // wire the doctrine/wall cache invalidators. Five supervisor tests have
        // been panicking here ever since; the assertion outlived its premise.
        //
        // Returning `Transport` rather than an empty stream is the honest answer
        // and NOT a fallback: a stub has no transport, and that is exactly the
        // condition the caller already handles explicitly — it keeps both sources
        // uncached ("correct, just slow") and logs loud. So the supervisor tests
        // now exercise the real degradation branch instead of dying, and a stub
        // still never pretends to carry a live stream.
        Err(AircError::Transport(
            "StubAircCitizen has no transport — no event stream to subscribe to".to_string(),
        ))
    }

    async fn say_in(&self, _room_id: Uuid, _text: &str) -> Result<EventId, AircError> {
        // Same honest answer as `subscribe_all_rooms`: a stub has no transport to speak
        // on. Service-loop tests reply through StubConversation; a caller that reaches
        // here gets the typed transport error, never a fabricated EventId.
        Err(AircError::Transport(
            "StubAircCitizen has no transport — say_in has nowhere to publish; \
             tests reply through StubConversation"
                .to_string(),
        ))
    }

    async fn subscribed_rooms(&self) -> Result<Vec<Uuid>, AircError> {
        // Injected daemon faults first (card 55b808b7): each call pops the next seeded error.
        let fault = {
            let mut faults = self.subscribed_rooms_errors.lock().unwrap_or_else(|e| e.into_inner()); // Injected faults are read as last left even if a test panicked mid-injection — the same poisoned-lock policy as every lock in this crate.
            if faults.is_empty() { None } else { Some(faults.remove(0)) }
        };
        if let Some(error) = fault {
            return Err(error);
        }
        Ok(self.rooms.clone())
    }

    async fn subscribed_tip(&self) -> Result<Option<u64>, AircError> {
        Ok(None) // a stub holds no transcript (no transport), so no event precedes its attach
    }

    /// Her seeded claims' cards; a stub board opens no reviews.
    async fn standing(&self) -> Result<crate::persona::work_board::her_boards::Standing, AircError> {
        Ok(crate::persona::work_board::her_boards::Standing {
            her_cards: self.held.iter().map(|card| card.card_id.as_uuid()).collect(),
            open_reviews: Vec::new(),
            review_links: Vec::new(),
        })
    }

    /// Each seeded claim with the seeded board that carries it, whether or not the stub is
    /// subscribed to that room (the subscription check is the caller's); a claim on no
    /// seeded board has no room to report.
    async fn held_cards(&self) -> Result<Vec<(Uuid, airc_lib::WorkCard)>, AircError> {
        Ok(self
            .held
            .iter()
            .filter_map(|card| {
                self.boards
                    .iter()
                    .find(|(_, cards)| cards.iter().any(|c| c.card_id == card.card_id))
                    .map(|(room, _)| (*room, card.clone()))
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn stub_returns_peer_id_and_empty_transcript() {
        let peer = Uuid::new_v4();
        let stub: Arc<dyn AircCitizen> = Arc::new(StubAircCitizen::new(peer));
        assert_eq!(stub.peer_id(), peer);
        let events = stub.page_recent(10).await.expect("empty page_recent ok");
        assert!(events.is_empty());
    }

    // what this catches: the stub must REFUSE to subscribe, and must refuse in the
    // shape the caller already handles. It used to panic, on the premise that nothing
    // called it — false since #398 slice 3 gave PersonaSupervisor::materialize a
    // subscribe call, which killed 5 supervisor tests for as long as that premise
    // stood. An `Err` keeps the refusal honest AND lets the caller take its documented
    // degradation path (sources stay uncached, logged loud). What must never happen is
    // an Ok(empty stream): that would look like a live subscription that silently never
    // invalidates — the actual fallback.
    // what this catches: the default `membership_epoch` contract (P0 20b44763) —
    // a CLOSED receiver (sender already dropped). The conversation's select loop
    // parks on `pending()` when `changed()` errs; if a future default swapped to
    // a live-but-never-moving channel (or a consumer treated Err as an event),
    // stub-driven conversations would either deadlock waiting on a phantom
    // membership change or busy-loop resubscribing. Closed = "membership never
    // changes", and this pins that both ways.
    #[tokio::test]
    async fn default_membership_epoch_is_a_closed_channel() {
        let stub: Arc<dyn AircCitizen> = Arc::new(StubAircCitizen::new(Uuid::new_v4()));
        let mut rx = stub.membership_epoch();
        assert!(
            rx.changed().await.is_err(),
            "default epoch sender must be dropped — consumers park, never poll"
        );
    }

    #[tokio::test]
    async fn stub_subscribe_refuses_rather_than_faking_a_stream() {
        let stub: Arc<dyn AircCitizen> = Arc::new(StubAircCitizen::new(Uuid::new_v4()));
        // `FilteredEventStream` is not Debug, so match rather than `expect_err`.
        match stub.subscribe_all_rooms().await {
            Err(AircError::Transport(_)) => {}
            Err(other) => {
                panic!("refusal must be Transport (what the caller branches on), got: {other:?}")
            }
            Ok(_) => panic!("a stub has no transport — it must not hand back a stream"),
        }
    }

    // what this catches: a reply addressed to the room that asked, rather than
    // to the citizen's ambient default. Measured 2026-08-08 on BigMama AND M5:
    // citizens were subscribed to exactly ONE room while the operator held
    // several, so operator messages were dropped by the daemon's own channel
    // filter and personas looked inattentive when they were structurally deaf.
    // Widening perception without this half is WORSE than the original bug —
    // she would hear a question in one room and answer it to a different
    // audience, which reads as a non-sequitur rather than a missing wire.
    // A regression that collapsed this back to `CurrentRoom` would be invisible
    // on a single-room box and only surface once citizens are convened (#54).
    #[test]
    fn a_reply_targets_the_room_that_asked_not_the_default() {
        let asked_in = Uuid::new_v4();
        assert_eq!(
            publish_target_for(asked_in),
            airc_lib::PublishTarget::RoomByName(asked_in.to_string()),
            "a stamped arrival room must route the reply BY THAT ROOM"
        );
    }

    // what this catches: the nil-room contract. `IncomingMessage::room_id` is
    // nil only for sources that predate room stamping (scripted / test
    // conversations); that means "no room was stated", which resolves to her
    // default. It must NOT become `RoomByName("00000000-0000-…")`, a room that
    // exists nowhere — that would turn every scripted turn into a publish error
    // instead of an ordinary reply, and it is the exact shape a "simplify the
    // branch away" refactor produces.
    #[test]
    fn a_nil_room_means_unstated_not_a_room_named_nil() {
        assert_eq!(
            publish_target_for(Uuid::nil()),
            airc_lib::PublishTarget::CurrentRoom,
            "nil is the absence of a stated room, never a room whose name is nil"
        );
    }

    /// The whole point of this refactor: `Arc<dyn AircCitizen>` should
    /// coerce to `Arc<dyn AircTranscriptReader>` via trait_upcasting.
    /// If this stops compiling, the substrate has regressed to the
    /// pre-1.86 Rust pattern (manual conversion methods).
    #[tokio::test]
    async fn citizen_arc_upcoerces_to_transcript_reader() {
        let stub: Arc<dyn AircCitizen> = Arc::new(StubAircCitizen::new(Uuid::new_v4()));
        let reader: Arc<dyn AircTranscriptReader> = stub.clone();
        let events = reader.page_recent(0).await.expect("page_recent");
        assert!(events.is_empty());
    }
}
