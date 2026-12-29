#![cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use airc_core::PeerId;
use airc_work::{CardCreated, Priority, RepoId, WorkCardId, WorkEvent};
use continuum_flow::dataflow::{Emitter, OwnerId};
use continuum_sage::component::{start, Running};
use tokio::sync::Semaphore;
use uuid::Uuid;

use super::*;

/// airc's log as this part reads it: a read lands only when the test lets it.
struct Log {
    holds: Vec<WorkEvent>,
    lands: Semaphore,
    reads: AtomicUsize,
}

impl Log {
    fn holding(holds: Vec<WorkEvent>, lands: usize) -> Arc<Self> {
        Arc::new(Log { holds, lands: Semaphore::new(lands), reads: AtomicUsize::new(0) })
    }
}

#[async_trait]
impl BoardLog for Log {
    async fn board(&self, _: &Room) -> Result<WorkBoardProjection, AircError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.lands.acquire().await.expect("the test never closes the log").forget(); // JUSTIFIED: the fixture holds the semaphore for its life
        Ok(WorkBoardProjection::replay_window(self.holds.iter().cloned()).expect("the fixture's events fold")) // JUSTIFIED: the fixture's own events
    }
}

pub(super) fn opened(title: &str) -> WorkEvent {
    WorkEvent::CardCreated(CardCreated {
        card_id: WorkCardId::new(),
        repo: RepoId::new("acme/continuum").expect("a well-formed repo id"), // JUSTIFIED: a literal
        title: title.to_owned(),
        body: None,
        priority: Priority::P2,
        lane_id: None,
        created_by: PeerId::new(),
        created_at_ms: 1,
        reviews: None,
        origin: None,
    })
}

struct Node {
    bus: &'static Bus,
    part: Running<Boards>,
    work: Emitter<Worked>,
}

impl Node {
    fn start() -> Self {
        let bus: &'static Bus = Box::leak(Box::new(Bus::new()));
        let work = bus.emitter::<Worked>(WORK).expect("the bus is this test's own"); // JUSTIFIED: a fresh bus
        let boards = Boards::on(bus).expect("no boards run on a fresh bus"); // JUSTIFIED: a fresh bus
        let part = start(boards, bus, OwnerId(Uuid::from_u128(1)), 1);
        Node { bus, part, work }
    }

    async fn follow(&self, name: &str, log: &Arc<Log>) -> (RoomId, Reader<RoomBoard>) {
        let channel = RoomId::from_uuid(Uuid::now_v7());
        let room = Room { version: 1, name: name.to_owned(), wire: std::path::PathBuf::new(), channel, joined_at_ms: 1 };
        let reader = room_board(self.bus, channel);
        assert!(self.part.tell(BoardsIn::Follow { room, log: Arc::clone(log) as Arc<dyn BoardLog> }).await);
        (channel, reader)
    }
}

async fn titles(reader: &mut Reader<RoomBoard>) -> Vec<String> {
    let said = reader.changed().await.expect("the part is running").value; // JUSTIFIED: the test holds the part
    match &*said {
        RoomBoard::Read(board) => board.cards.iter().map(|card| card.title.clone()).collect(),
        RoomBoard::Unreadable => panic!("the fixture's log reads"),
    }
}

// what this catches: one changed card costing one whole board read per resident, each made inside the turn that asked
// (the index this replaces). An event is folded where it is heard: the log is read once, at first sight.
#[tokio::test]
async fn a_work_event_is_folded_without_reading_the_log_again() {
    let mut node = Node::start();
    let log = Log::holding(vec![opened("first")], 1);
    let (room, mut board) = node.follow("residents", &log).await;
    assert_eq!(titles(&mut board).await, ["first"]);
    node.work.emit(Worked { room, lamport: 7, event: opened("second") });
    let mut now = titles(&mut board).await;
    now.sort();
    assert_eq!(now, ["first", "second"]);
    assert_eq!(log.reads.load(Ordering::SeqCst), 1, "the second board came from the event alone");
}

// what this catches: one slow room holding every other board (`work/get` on the Intel node read her rooms one after
// another, 121-161 s, 44c5612e). A read that never lands holds neither another room's read nor its events, and a
// reader of the stuck room is told at once that nothing has been said of it.
#[tokio::test]
async fn a_room_whose_read_never_lands_holds_no_other_room() {
    let mut node = Node::start();
    let (stuck, reading) = (Log::holding(Vec::new(), 0), Log::holding(vec![opened("first")], 1));
    let (_, stuck_board) = node.follow("stuck", &stuck).await;
    let (room, mut board) = node.follow("residents", &reading).await;
    assert_eq!(titles(&mut board).await, ["first"]);
    node.work.emit(Worked { room, lamport: 7, event: opened("second") });
    assert_eq!(titles(&mut board).await.len(), 2);
    assert!(stuck_board.latest().is_none(), "an unread room says nothing, never an empty board");
}

// what this catches: an event older than one already folded applied on top of it (its state would win over a newer
// one). The room is read from the log instead, whose order is the authority.
#[tokio::test]
async fn an_event_out_of_order_reads_the_room_again() {
    let mut node = Node::start();
    let log = Log::holding(vec![opened("first")], 2);
    let (room, mut board) = node.follow("residents", &log).await;
    assert_eq!(titles(&mut board).await, ["first"]);
    node.work.emit(Worked { room, lamport: 9, event: opened("second") });
    assert_eq!(titles(&mut board).await.len(), 2);
    node.work.emit(Worked { room, lamport: 8, event: opened("late") });
    assert_eq!(titles(&mut board).await, ["first"], "what the log holds, read again");
    assert_eq!(log.reads.load(Ordering::SeqCst), 2);
}

// what this catches: a mind reading a board that does not hold her own write (a claim she just made reads as no
// claim, and she pulls a second card). Her write is answered only by a read begun after it. And (card 982806d3)
// a write read back that the node never says: a turn reads her holds again only when it does, so a claim taken
// during a turn would move no hands. A read that answered no writer says nothing.
#[tokio::test]
async fn her_write_is_answered_by_a_read_begun_after_it() {
    let node = Node::start();
    let log = Log::holding(vec![opened("first")], 0);
    let (room, _board) = node.follow("residents", &log).await;
    let mut writes = node.bus.reader::<WriteReadBack>(WRITE_READ_BACK, Key::ONE);
    let (seen, mut read_back) = oneshot::channel();
    assert!(node.part.tell(BoardsIn::Wrote { room, seen }).await);
    log.lands.add_permits(1);
    while log.reads.load(Ordering::SeqCst) < 2 {
        tokio::task::yield_now().await;
    }
    assert!(read_back.try_recv().is_err(), "the read running when she wrote may not hold her write");
    assert!(writes.latest().is_none(), "a read that answered no writer is not a write read back");
    log.lands.add_permits(1);
    assert!(read_back.await.is_ok(), "the next one does");
    // what this catches (Codex's review of #6722): the writer answered before the node said so, so a
    // writer resuming on another thread read her holds as unchanged and kept stale hands one more act.
    assert_eq!(writes.latest().map(|said| said.value.room), Some(room), "and the node has already said her write was read back");
}
