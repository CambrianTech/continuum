//! The one feed: the core's single inbound seam reaches every resident's senses.
//!
//! EVENT-MIND.md §1b and the 2026-10-04 one-feed decision (Cormac, BigMama, Fable): the core holds
//! one attach per room; that feed is the one truth and her perception renders it. Every room's
//! attach task hands its events to [`hear`]; the Feed part classifies each event once and says
//! it on the node bus's feed topic, which every resident's senses hear (object model 5.7: many producers
//! into a worker, fanned out by handle). An emit never waits: each resident's threads have their own
//! window (`Slack`: grown by each overrun they measure), so one resident's slow senses never holds the
//! feed or anyone else's perception; one that falls a window behind sees the gap in the revisions, and
//! the transcript stays the one truth to page from.

use std::sync::OnceLock;

use airc_core::TranscriptEvent;
use continuum_airc_protocol::ConversationEvent;
use continuum_flow::dataflow::{Emitter, TopicName};
use continuum_sage::component::Bus;

use crate::cognition::conversation::room_event::{room_work_from_event, room_work_of, RoomWork};
use crate::cognition::conversation::salience::BoardChange;

/// What one event is, classified once for every resident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fed {
    Speech,
    /// A citizen's trace of her own work, by its header ([`continuum_airc_protocol::LineKind::Receipt`]): in the
    /// room's transcript for whoever reads it, never news to a mind.
    Receipt,
    Board(BoardChange),
    /// A work fact the mind does not yet render as a board change.
    OtherWork(String),
    NotPerception(&'static str),
}

/// A room event as every resident's senses receive it: the event and what it is.
#[derive(Debug)]
pub struct Arrival {
    pub event: ConversationEvent,
    pub fed: Fed,
}

/// One work event of a room, decoded once by the feed and checked against the peer that signed it: what a part that
/// keeps a board folds. Its own topic, so a part that keeps boards hears no chat and a busy room's talk is never a
/// gap in what it heard.
#[derive(Debug)]
pub struct Worked {
    pub room: airc_core::RoomId,
    pub lamport: u64,
    pub event: airc_work::WorkEvent,
}

/// Where every room's work events are said: a topic on the node's bus.
pub const WORK: TopicName = TopicName("node/work");

/// Classify once: a typed work fact first, else a room line by what its publisher declared it (spoken, or a
/// receipt of her own work), else not perception. Pure.
pub fn classify(event: &TranscriptEvent) -> Fed {
    taken(event).0
}

/// What `event` is to a mind, and the work event it carries, from one decode of its body.
fn taken(event: &TranscriptEvent) -> (Fed, Option<airc_work::WorkEvent>) {
    if airc_work::transcript_is_work_event(event) {
        return match airc_work::decode_transcript_work_event(event) {
            Ok(item) => (fed_of(room_work_of(&item.event)), Some(item.event)),
            Err(_) => (Fed::NotPerception("work_event_decode_error"), None),
        };
    }
    let fed = match room_work_from_event(event) {
        Ok(Some(work)) => fed_of(Ok(work)),
        Err(reason) => Fed::NotPerception(reason),
        Ok(None) => match crate::cognition::conversation::room_event::room_content_from_event(event) {
            Ok(_) => match continuum_airc_protocol::LineKind::of(event.kind, &event.headers) {
                continuum_airc_protocol::LineKind::Spoken => Fed::Speech,
                continuum_airc_protocol::LineKind::Receipt => Fed::Receipt,
            },
            Err(reason) => Fed::NotPerception(reason),
        },
    };
    (fed, None)
}

/// A work fact as the mind hears it. Pure.
fn fed_of(work: Result<RoomWork, &'static str>) -> Fed {
    match work {
        Ok(RoomWork::Reviewed { card_id, outcome, reviewer, review }) => Fed::Board(BoardChange::Reviewed { card_id, outcome, reviewer, review }),
        Ok(RoomWork::StateChanged { card_id, by, state: airc_work::CardState::Merged | airc_work::CardState::Closed }) => Fed::Board(BoardChange::Settled { card_id, by }),
        Ok(RoomWork::StateChanged { card_id, by, .. }) => Fed::Board(BoardChange::Moved { card_id, by }),
        Ok(RoomWork::Opened { card_id, by, reviews }) => Fed::Board(BoardChange::Opened { card_id, by, reviews }),
        Ok(RoomWork::Merged { card_id, by }) => Fed::Board(BoardChange::Settled { card_id, by }),
        Ok(RoomWork::Released { card_id, by }) => Fed::Board(BoardChange::Released { card_id, by }),
        Ok(RoomWork::Claimed { card_id, owner, .. }) => Fed::Board(BoardChange::Moved { card_id, by: owner }),
        Ok(RoomWork::Submitted { card_id, publisher, .. }) => Fed::Board(BoardChange::Moved { card_id, by: publisher }),
        Ok(RoomWork::Other { kind }) => Fed::OtherWork(kind),
        Err(reason) => Fed::NotPerception(reason),
    }
}

/// Where every resident's senses hear room events: a topic on the node's bus.
pub const FEED: TopicName = TopicName("node/feed");

/// The one feed's emitter on the node's bus, claimed on first use. No worker: the feed only
/// classifies an event and says it, so the hearing task does that itself. A worker of its own was a
/// task on whichever runtime first heard an event, and when that runtime ended (a test's) every later
/// event went nowhere: CI's core suite hung for an hour on a resident that never woke (2026-11-23).
/// An emit never waits (each subscriber has its own window), so the lock is held only for the append.
static FEED_EMITTER: OnceLock<Option<parking_lot::Mutex<Said>>> = OnceLock::new();

/// What the feed says each event on, under one lock so both topics keep the order events came in.
struct Said {
    arrivals: Emitter<Arrival>,
    work: Emitter<Worked>,
}

fn feed() -> &'static Option<parking_lot::Mutex<Said>> {
    FEED_EMITTER.get_or_init(|| {
        let node = continuum_sage::component::node();
        let arrivals = node.emitter::<Arrival>(FEED).ok()?;
        let work = node.emitter::<Worked>(WORK).ok()?;
        Some(parking_lot::Mutex::new(Said { arrivals, work }))
    })
}

/// The node's bus: topics every resident shares (the one feed).
pub fn node_bus() -> &'static Bus {
    feed();
    continuum_sage::component::node()
}

/// One room event, from the core's one inbound seam. Only the header classifier
/// (`continuum_airc_protocol::classify_inbound`) constructs a [`ConversationEvent`], so a peer
/// command or protocol frame cannot reach a mind (2026-10-30). Never waits.
pub async fn hear(event: ConversationEvent) {
    match feed() {
        Some(feed) => {
            // decoded and classified outside the lock
            let (fed, work) = taken(event.event());
            let worked = work.map(|work| Worked { room: event.event().room_id, lamport: event.event().lamport, event: work });
            let mut feed = feed.lock();
            // The board's copy first: a part a line wakes finds its board already on the way.
            if let Some(worked) = worked {
                feed.work.emit(worked);
            }
            feed.arrivals.emit(Arrival { event, fed });
        }
        None => continuum_base::probe!(class = "mind.feed.stopped", "the one feed's topic is claimed elsewhere; no resident hears this event"),
    }
}

/// Bridges one room's transcript into this core (at most once per room). The airc layer owns
/// the attach streams and installs this when it stands them up.
pub type RoomAttacher = fn(airc_core::RoomId);

static ROOM_ATTACHER: parking_lot::RwLock<Option<RoomAttacher>> = parking_lot::RwLock::new(None);

/// Install the one room attacher. A second install replaces the first.
pub fn install_room_attacher(attacher: RoomAttacher) {
    *ROOM_ATTACHER.write() = Some(attacher);
}

/// Under one feed she perceives only rooms the core has attached, so every room she is in is
/// attached (Cormac, #4731: a room she joined herself never goes silent for her).
pub fn attach_rooms(rooms: &[uuid::Uuid]) {
    let Some(attach) = *ROOM_ATTACHER.read() else { return }; // no transport attached in this process
    for room in rooms {
        attach(airc_core::RoomId::from_uuid(*room));
    }
}
