//! One room's board as it stands on this node: how far its fold has got, and what each thing that happens to it
//! asks for.
//!
//! It reads nothing and says nothing. A caller tells it what happened (an event was heard, a read began, a read
//! landed) and it answers what to do; [`super::Followed`] does it. So the rules of the fold are in one place and
//! are tested without a worker, a bus or a log: when an event is news to the readers of the board, when the fold
//! can no longer be trusted, and what a room that has never read says of itself.

use std::sync::Arc;

use airc_lib::WorkBoardProjection;
use airc_work::{Fold, ProjectionError};

use super::RoomBoard;
use crate::cognition::room::feed::Worked;

/// Why a room is read from the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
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

/// What an event heard asks of its room.
#[derive(Debug)]
pub(super) enum Heard {
    /// Nothing to say: the board already held it, or a read is running and will be followed by another.
    Quiet,
    /// The board changed: every reader is told.
    News(RoomBoard),
    /// The fold cannot be trusted past this event: the log is read.
    Read(Why),
    /// airc's fold refused it: the log is read, and the refusal is the caller's to record.
    Refused(ProjectionError),
}

/// What a landed read asks of its room.
#[derive(Debug)]
pub(super) struct Landed {
    /// What the readers are told, when the read changed what they may know.
    pub says: Option<RoomBoard>,
    /// Why the log is read once more: something came while this read was running.
    pub again: Option<Why>,
}

enum Progress {
    /// A read is running; `moved` is why another follows it, when something came since it began.
    Reading { moved: Option<Why> },
    Current { board: WorkBoardProjection, through: Option<u64> },
    /// The last read failed: the last board said stands, and the room's next event reads it again.
    Failed,
}

pub(super) struct Standing {
    fold: Progress,
    /// A room that has read once keeps its last board through a failed read; one that never has says so.
    has_read: bool,
}

impl Standing {
    /// A room just followed: nothing is known of it until its first read lands.
    pub(super) fn unread() -> Self {
        Standing { fold: Progress::Failed, has_read: false }
    }

    /// A read of the log begins.
    pub(super) fn reading(&mut self) {
        self.fold = Progress::Reading { moved: None };
    }

    pub(super) fn hear(&mut self, worked: &Worked) -> Heard {
        let lamport = worked.lamport;
        match &mut self.fold {
            Progress::Reading { moved } => {
                *moved = Some(Why::MovedSince);
                Heard::Quiet
            }
            Progress::Failed => Heard::Read(Why::MovedSince),
            Progress::Current { through: Some(through), .. } if lamport < *through => Heard::Read(Why::OutOfOrder),
            Progress::Current { board, through } => match board.apply_windowed(&worked.event) {
                // A copy of what the board held is not news to anyone reading it.
                Ok(Fold::Unchanged) => {
                    *through = Some(lamport);
                    Heard::Quiet
                }
                // A rule that left an event without its effect is recorded on the board, so it is news too.
                Ok(Fold::Changed | Fold::Unapplied(_)) => {
                    *through = Some(lamport);
                    Heard::News(RoomBoard::Read(Arc::new(board.snapshot())))
                }
                Err(refused) => Heard::Refused(refused),
            },
        }
    }

    /// Someone asks for the log to be read. `Some` is a read to begin now; `None` follows the one that is running.
    pub(super) fn asked(&mut self, why: Why) -> Option<Why> {
        match &mut self.fold {
            Progress::Reading { moved } => {
                *moved = Some(why);
                None
            }
            Progress::Current { .. } | Progress::Failed => Some(why),
        }
    }

    /// The running read ended: with the room's board, or with none.
    pub(super) fn landed(&mut self, board: Option<WorkBoardProjection>) -> Landed {
        let again = match self.fold {
            Progress::Reading { moved } => moved,
            Progress::Current { .. } | Progress::Failed => None,
        };
        let says = match board {
            Some(board) => {
                let said = RoomBoard::Read(Arc::new(board.snapshot()));
                self.has_read = true;
                self.fold = Progress::Current { board, through: None };
                Some(said)
            }
            None => {
                self.fold = Progress::Failed;
                (!self.has_read).then_some(RoomBoard::Unreadable)
            }
        };
        Landed { says, again }
    }
}

#[cfg(test)]
mod tests {
    use airc_core::RoomId;
    use uuid::Uuid;

    use super::super::tests::opened;
    use super::*;

    fn read(holds: Vec<airc_work::WorkEvent>) -> Standing {
        let mut standing = Standing::unread();
        standing.reading();
        let board = WorkBoardProjection::replay_window(holds).expect("the fixture's events fold"); // JUSTIFIED: the fixture's own events
        assert!(matches!(standing.landed(Some(board)).says, Some(RoomBoard::Read(_))));
        standing
    }

    fn worked(lamport: u64, event: airc_work::WorkEvent) -> Worked {
        Worked { room: RoomId::from_uuid(Uuid::from_u128(1)), lamport, event }
    }

    // what this catches: an event the board already held (a replay, or one fact recorded by two peers) said to every
    // reader as a new board, so each mind's board readers woke for nothing (#6523). It still moves the fold on: an
    // event older than it is out of order afterwards. A card created twice is airc's refusal, and reads the log.
    #[test]
    fn an_event_the_board_already_held_is_not_news_and_still_moves_the_fold_on() {
        let first = opened("first");
        let airc_work::WorkEvent::CardCreated(card) = &first else { panic!("the fixture opens a card") };
        let open_again = airc_work::WorkEvent::CardStateChanged(airc_work::CardStateChanged {
            card_id: card.card_id,
            state: airc_work::CardState::Open,
            changed_by: card.created_by,
            changed_at_ms: 2,
        });
        let mut standing = read(vec![first.clone()]);
        assert!(matches!(standing.hear(&worked(7, open_again)), Heard::Quiet));
        assert!(matches!(standing.hear(&worked(8, opened("second"))), Heard::News(RoomBoard::Read(board)) if board.cards.len() == 2));
        assert!(matches!(standing.hear(&worked(6, opened("late"))), Heard::Read(Why::OutOfOrder)));
        assert!(matches!(standing.hear(&worked(9, first)), Heard::Refused(_)));
    }

    // what this catches: an event heard while the log is being read lost (the read may have begun before the log
    // held it) or folded onto a board the read is about to replace. It asks for one more read once this one lands.
    #[test]
    fn an_event_heard_during_a_read_asks_for_another_when_it_lands() {
        let mut standing = Standing::unread();
        standing.reading();
        assert!(matches!(standing.hear(&worked(7, opened("first"))), Heard::Quiet));
        assert_eq!(standing.asked(Why::Wrote), None, "a read is running: the ask follows it");
        let landed = standing.landed(Some(WorkBoardProjection::replay_window(Vec::new()).expect("an empty log folds"))); // JUSTIFIED: no events
        assert!(matches!(landed.says, Some(RoomBoard::Read(_))), "what it read is said once, stale or not");
        assert_eq!(landed.again, Some(Why::Wrote));
        standing.reading();
        let next = standing.landed(Some(WorkBoardProjection::replay_window(Vec::new()).expect("an empty log folds"))); // JUSTIFIED: no events
        assert_eq!(next.again, None, "one more read, not one per thing that came");
    }

    // what this catches: a failed read replacing a board that had read with "unreadable" (she loses every card she
    // could see), or a room that never read saying nothing forever (her other rooms then wait on it).
    #[test]
    fn a_failed_read_says_unreadable_only_of_a_room_that_never_read() {
        let mut never = Standing::unread();
        never.reading();
        assert!(matches!(never.landed(None).says, Some(RoomBoard::Unreadable)));
        assert!(matches!(never.hear(&worked(7, opened("first"))), Heard::Read(Why::MovedSince)), "its next event reads it again");

        let mut had = read(vec![opened("first")]);
        had.reading();
        assert!(had.landed(None).says.is_none(), "the last board said stands");
    }
}
