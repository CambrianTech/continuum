//! The boards: one part of the node holding each followed room's work board, said as state every reader shares.
//!
//! It hears the feed's work topic (`node/work`), whose events arrive decoded once. Each is folded into its room's
//! board by airc's own apply, and the board is said once under the room's key. A reader takes a handle to the newest
//! frame and never waits: a slow airc leaves the last board standing, with its frame number saying how far it has got.
//!
//! What it replaces: an index per resident that marked a room stale and made the next asker read the whole board
//! again, so one changed card was one read per resident; and a walk that read her rooms one after another
//! (`work/get` on the Intel node, 121-161 s with the card's own board read in under one).
//!
//! airc's log stays the authority. A room is read from it when it is first followed and whenever the fold cannot be
//! trusted: an event out of order, one the board refuses, or a gap in the feed. Reads run off this worker, every
//! room at once, and a room has one read in flight.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use airc_core::RoomId;
use airc_lib::{AircError, Room, WorkBoardProjection};
use airc_work::BoardSnapshot;
use async_trait::async_trait;
use continuum_flow::dataflow::{Event, Publisher, Reader, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{node, Bus, Component, Ctx, Key, Owner, Panicked, Slack, Teller, Urgency, Wiring};
use tokio::sync::oneshot;

use crate::cognition::room::feed::{Worked, WORK};

#[cfg(test)]
mod tests;

/// Each followed room's newest board, keyed by the room.
pub const ROOM_BOARD: TopicName = TopicName("node/room-board");

/// The read this part makes of airc's log: one room's whole board.
#[async_trait]
pub trait BoardLog: Send + Sync {
    async fn board(&self, room: &Room) -> Result<WorkBoardProjection, AircError>;
}

#[async_trait]
impl BoardLog for airc_lib::Airc {
    async fn board(&self, room: &Room) -> Result<WorkBoardProjection, AircError> {
        self.project_room_work_board(room, airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE).await
    }
}

/// What is known of a followed room's board. Nothing said yet is not this: the room's first read is still running.
#[derive(Debug, Clone)]
pub enum RoomBoard {
    Read(Arc<BoardSnapshot>),
    /// It has never read: a room whose log is gone must not stop her reading the others.
    Unreadable,
}

/// The node's boards, for the readers and writers of this process. Empty in a process that runs no node (a test, a
/// one-shot command), whose readers read airc's log themselves.
static NODE: OnceLock<Teller<Boards>> = OnceLock::new();

/// Start the node's boards as one of its parts, at boot.
pub fn start_on(parts: &mut Owner) {
    if NODE.set(parts.start(Boards::on(node()))).is_err() {
        continuum_base::probe!(class = "boards.started_twice", "the node's boards already run: readers keep the first");
    }
}

pub(super) fn node_boards() -> Option<&'static Teller<Boards>> {
    NODE.get()
}

/// Where a reader takes `room`'s newest board from. Whether she may read it is her membership's answer, not this
/// part's: it holds every room somebody on the node follows.
pub fn room_board(bus: &Bus, room: RoomId) -> Reader<RoomBoard> {
    bus.reader(ROOM_BOARD, Key::of(room.as_uuid()))
}

/// Why a room was read from the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    Followed,
    /// An event older than one already folded.
    OutOfOrder,
    /// airc's fold refused the event.
    Refused,
    /// The feed moved past events this part never heard.
    Gap,
    /// An event came while the last read was running or after it failed.
    MovedSince,
    /// One of this node's minds wrote to it and waits to read her write back.
    Wrote,
}

pub enum BoardsIn {
    Heard(Event<Worked>),
    /// Someone on the node is in `room`; `log` reads it as them.
    Follow { room: Room, log: Arc<dyn BoardLog> },
    /// A write to `room` was accepted; `seen` is answered when a read begun after it landed, and dropped when
    /// that read failed or the room is not followed.
    Wrote { room: RoomId, seen: oneshot::Sender<()> },
    Read { room: RoomId, ended: Result<Result<WorkBoardProjection, AircError>, Panicked> },
}

impl From<Event<Worked>> for BoardsIn {
    fn from(event: Event<Worked>) -> Self {
        BoardsIn::Heard(event)
    }
}

enum Fold {
    /// A read is running; `moved` is why another follows it, when something came since it began.
    Reading { moved: Option<Why> },
    Current { board: WorkBoardProjection, through: Option<u64> },
    /// The last read failed: the last board said stands, and the room's next event reads it again.
    Failed,
}

struct Followed {
    room: Room,
    log: Arc<dyn BoardLog>,
    said: Publisher<RoomBoard>,
    fold: Fold,
    has_read: bool,
    /// Writers the running read answers, and those that came after it began.
    answers: Vec<oneshot::Sender<()>>,
    waiting: Vec<oneshot::Sender<()>>,
}

pub struct Boards {
    bus: &'static Bus,
    rooms: HashMap<RoomId, Followed>,
    slack: Slack,
}

impl Boards {
    pub fn on(bus: &'static Bus) -> Self {
        Boards { bus, rooms: HashMap::new(), slack: Slack::default() }
    }

    fn follow(&mut self, room: Room, log: Arc<dyn BoardLog>, ctx: &Ctx<Self>) {
        let id = room.channel;
        if let Some(followed) = self.rooms.get_mut(&id) {
            followed.log = log; // the newest member's handle: the one that followed first may have left
            return;
        }
        match self.bus.publisher(ROOM_BOARD, Key::of(id.as_uuid())) {
            Ok(said) => {
                let mut followed = Followed { room, log, said, fold: Fold::Failed, has_read: false, answers: Vec::new(), waiting: Vec::new() };
                followed.read(Why::Followed, ctx);
                self.rooms.insert(id, followed);
            }
            Err(taken) => continuum_base::probe!(class = "boards.room_taken", room = %id, topic = taken.0 .0, "another writer says this room's board: it is not followed here"),
        }
    }
}

impl Followed {
    /// Read the room off this worker; its board stays as last said until the read lands.
    fn read(&mut self, why: Why, ctx: &Ctx<Boards>) {
        let (room, log, id) = (self.room.clone(), Arc::clone(&self.log), self.room.channel);
        self.fold = Fold::Reading { moved: None };
        self.answers.append(&mut self.waiting);
        continuum_base::probe!(class = "boards.read", room = %id, why = ?why, "a room's board is read from airc's log");
        ctx.run(async move { log.board(&room).await }, move |ended| BoardsIn::Read { room: id, ended });
    }

    fn hear(&mut self, worked: &Worked, ctx: &Ctx<Boards>) {
        let lamport = worked.lamport;
        match &mut self.fold {
            Fold::Reading { moved } => *moved = Some(Why::MovedSince),
            Fold::Failed => self.read(Why::MovedSince, ctx),
            Fold::Current { through: Some(through), .. } if lamport < *through => self.read(Why::OutOfOrder, ctx),
            Fold::Current { board, through } => match board.apply_windowed(&worked.event) {
                // A copy of what the board held is not news to anyone reading it; a refusal is recorded on the board.
                Ok(airc_work::Fold::Unchanged) => *through = Some(lamport),
                Ok(airc_work::Fold::Changed | airc_work::Fold::Unapplied(_)) => {
                    *through = Some(lamport);
                    let said = RoomBoard::Read(Arc::new(board.snapshot()));
                    ctx.publish(&mut self.said, said);
                }
                Err(refused) => {
                    continuum_base::probe!(class = "boards.refused", room = %self.room.channel, error = %refused, "airc's fold refused an event: the room is read again");
                    self.read(Why::Refused, ctx);
                }
            },
        }
    }

    fn landed(&mut self, ended: Result<Result<WorkBoardProjection, AircError>, Panicked>, ctx: &Ctx<Boards>) {
        let moved = match self.fold {
            Fold::Reading { moved } => moved,
            Fold::Current { .. } | Fold::Failed => None,
        };
        match ended {
            Ok(Ok(board)) => {
                let said = RoomBoard::Read(Arc::new(board.snapshot()));
                ctx.publish(&mut self.said, said);
                self.has_read = true;
                self.fold = Fold::Current { board, through: None };
                for seen in self.answers.drain(..) {
                    if seen.send(()).is_err() {
                        continuum_base::probe!(class = "boards.writer_gone", room = %self.room.channel, "a writer left before her write was read back");
                    }
                }
            }
            Ok(Err(error)) => {
                self.failed(ctx);
                continuum_base::probe!(class = "boards.unread", room = %self.room.channel, error = %error, "a room's board did not read: the last one stands until its next event");
            }
            Err(Panicked) => {
                self.failed(ctx);
                continuum_base::probe!(class = "boards.unread", room = %self.room.channel, "a room's board read panicked: the last one stands until its next event");
            }
        }
        // The log may or may not have held what came while it was read.
        if let Some(why) = moved {
            self.read(why, ctx);
        }
    }

    /// The last board said stands; a room that never read says so. Its writers are dropped unanswered: their writes
    /// were not read back.
    fn failed(&mut self, ctx: &Ctx<Boards>) {
        self.fold = Fold::Failed;
        self.answers.clear();
        if !self.has_read {
            ctx.publish(&mut self.said, RoomBoard::Unreadable);
        }
    }

    /// Read the room again: now, or right after the read that is running.
    fn read_again(&mut self, why: Why, ctx: &Ctx<Boards>) {
        match &mut self.fold {
            Fold::Reading { moved } => *moved = Some(why),
            Fold::Current { .. } | Fold::Failed => self.read(why, ctx),
        }
    }
}

impl Component for Boards {
    type Input = BoardsIn;
    const NAME: &'static str = "boards";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<Worked>(WORK, self.slack.holds());
    }

    async fn handle(&mut self, input: BoardsIn, ctx: &mut Ctx<Self>) {
        match input {
            BoardsIn::Heard(event) => {
                if let Some(overrun) = self.slack.heard(event.revision.through) {
                    ctx.resize(WORK, overrun.holds);
                    for followed in self.rooms.values_mut() {
                        followed.read_again(Why::Gap, ctx);
                    }
                }
                if let Some(followed) = self.rooms.get_mut(&event.value.room) {
                    followed.hear(&event.value, ctx);
                }
            }
            BoardsIn::Follow { room, log } => self.follow(room, log, ctx),
            BoardsIn::Wrote { room, seen } => {
                if let Some(followed) = self.rooms.get_mut(&room) {
                    followed.waiting.push(seen);
                    followed.read_again(Why::Wrote, ctx);
                }
            }
            BoardsIn::Read { room, ended } => {
                if let Some(followed) = self.rooms.get_mut(&room) {
                    followed.landed(ended, ctx);
                }
            }
        }
        ctx.need(Urgency::Content);
    }
}
