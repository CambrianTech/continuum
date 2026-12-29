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

mod standing;
#[cfg(test)]
mod tests;

use standing::{Heard, Landed, Standing, Why};

/// Each followed room's newest board, keyed by the room.
pub const ROOM_BOARD: TopicName = TopicName("node/room-board");

/// The node's accepted board writes, said each time one is read back into the board its writer reads: a claim, a
/// release, a lease taken again. What a mind on this node holds moves only when this does, so a turn reads her
/// holds again at a new revision of it and never between two.
pub const WRITE_READ_BACK: TopicName = TopicName("node/board-write-read-back");

/// The room whose board last took a write from this node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteReadBack {
    pub room: RoomId,
}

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
    let started = Boards::on(node()).map(|boards| NODE.set(parts.start(boards)));
    if !matches!(started, Some(Ok(()))) {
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

struct Followed {
    room: Room,
    log: Arc<dyn BoardLog>,
    said: Publisher<RoomBoard>,
    standing: Standing,
    /// Writers the running read answers, and those that came after it began.
    answers: Vec<oneshot::Sender<()>>,
    waiting: Vec<oneshot::Sender<()>>,
}

pub struct Boards {
    bus: &'static Bus,
    rooms: HashMap<RoomId, Followed>,
    slack: Slack,
    /// Where this part says a write was read back.
    wrote: Publisher<WriteReadBack>,
}

impl Boards {
    /// The boards of `bus`. `None` when boards already run on it: one part says its writes.
    pub fn on(bus: &'static Bus) -> Option<Self> {
        let wrote = bus.publisher(WRITE_READ_BACK, Key::ONE).ok()?; // a taken topic is the one refusal: boards already run here
        Some(Boards { bus, rooms: HashMap::new(), slack: Slack::default(), wrote })
    }

    fn follow(&mut self, room: Room, log: Arc<dyn BoardLog>, ctx: &Ctx<Self>) {
        let id = room.channel;
        if let Some(followed) = self.rooms.get_mut(&id) {
            followed.log = log; // the newest member's handle: the one that followed first may have left
            return;
        }
        match self.bus.publisher(ROOM_BOARD, Key::of(id.as_uuid())) {
            Ok(said) => {
                let mut followed = Followed { room, log, said, standing: Standing::unread(), answers: Vec::new(), waiting: Vec::new() };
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
        self.standing.reading();
        self.answers.append(&mut self.waiting);
        continuum_base::probe!(class = "boards.read", room = %id, why = ?why, "a room's board is read from airc's log");
        ctx.run(async move { log.board(&room).await }, move |ended| BoardsIn::Read { room: id, ended });
    }

    fn hear(&mut self, worked: &Worked, ctx: &Ctx<Boards>) {
        match self.standing.hear(worked) {
            Heard::Quiet => {}
            Heard::News(board) => {
                ctx.publish(&mut self.said, board);
            }
            Heard::Read(why) => self.read(why, ctx),
            Heard::Refused(refused) => {
                continuum_base::probe!(class = "boards.refused", room = %self.room.channel, error = %refused, "airc's fold refused an event: the room is read again");
                self.read(Why::Refused, ctx);
            }
        }
    }

    /// The writers this read answers: their writes are now in the board they read. They are answered by
    /// [`Followed::answer`], after the node has said so.
    fn landed(&mut self, ended: Result<Result<WorkBoardProjection, AircError>, Panicked>, ctx: &Ctx<Boards>) -> Vec<oneshot::Sender<()>> {
        let (board, unread) = match ended {
            Ok(Ok(board)) => (Some(board), None),
            Ok(Err(error)) => (None, Some(error.to_string())),
            Err(Panicked) => (None, Some(String::from("the read panicked"))),
        };
        if let Some(error) = &unread {
            continuum_base::probe!(class = "boards.unread", room = %self.room.channel, error = %error, "a room's board did not read: the last one stands until its next event");
        }
        let read = board.is_some();
        let Landed { says, again } = self.standing.landed(board);
        if let Some(says) = says {
            ctx.publish(&mut self.said, says);
        }
        let mut answers = std::mem::take(&mut self.answers);
        // A read that failed answers no writer: her write was not read back, and she is dropped unanswered.
        if !read {
            answers.clear();
        }
        // The log may or may not have held what came while it was read.
        if let Some(why) = again {
            self.read(why, ctx);
        }
        answers
    }

    /// Tell each writer her write was read back.
    fn answer(&self, answers: Vec<oneshot::Sender<()>>) {
        for seen in answers {
            if seen.send(()).is_err() {
                continuum_base::probe!(class = "boards.writer_gone", room = %self.room.channel, "a writer left before her write was read back");
            }
        }
    }

    /// Read the room again: now, or right after the read that is running.
    fn read_again(&mut self, why: Why, ctx: &Ctx<Boards>) {
        if let Some(why) = self.standing.asked(why) {
            self.read(why, ctx);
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
                    continuum_base::probe!(class = "boards.gap", missed = overrun.missed, holds = overrun.holds.get() as u64, rooms = self.rooms.len() as u64, "the work feed overran this part's window: it grows by what it missed, and every followed room is read again");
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
                    let answers = followed.landed(ended, ctx);
                    if !answers.is_empty() {
                        // Said before any writer is answered: a writer resumes on another thread and reads what
                        // she holds at once, and must find this write unread (Codex's review of #6722).
                        ctx.publish(&mut self.wrote, WriteReadBack { room });
                    }
                    followed.answer(answers);
                }
            }
        }
        ctx.need(Urgency::Content);
    }
}
