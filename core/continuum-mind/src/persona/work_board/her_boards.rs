//! The boards of the rooms a citizen stands in, and what on them is hers: read from the node's one part that keeps
//! them ([`super::boards`]), by handle, without a read of airc's log.
//!
//! The first look at a room follows it and waits for its first board; every later one takes the newest at once. So a
//! mind is never told she holds nothing because a board had not been read (2026-09-13, a second pull at boot), and a
//! stuck airc leaves her the last board. A room that cannot be read is skipped, so a dead room hides no other.
//! A process that runs no node reads the log itself, every room at once.

use std::sync::Arc;

use airc_lib::{Airc, AircError, Room, WorkCard, WorkCardId};
use airc_core::PeerId;
use airc_work::{BoardSnapshot, WorkSubmissionReview};
use continuum_base::time::EpochMs;
use continuum_sage::component::{node, Teller};
use tokio::sync::oneshot;

use super::boards::{node_boards, room_board as said, BoardLog, Boards, BoardsIn, RoomBoard};

#[cfg(test)]
mod tests;

/// The rooms `airc`'s scope subscribes to, in subscription order.
async fn subscribed_rooms(airc: &Airc) -> Result<Vec<Room>, AircError> {
    Ok(airc.subscription_set().await?.all().map(|sub| sub.as_room()).collect())
}

/// What the node knows of `room`'s board: the newest at once, or its first when nobody has followed the room yet.
async fn known(airc: &Airc, room: &Room, boards: &Teller<Boards>) -> Option<Arc<RoomBoard>> {
    let mut reader = said(node(), room.channel);
    if let Some(newest) = reader.latest() {
        return Some(newest.value);
    }
    if !boards.tell(BoardsIn::Follow { room: room.clone(), log: Arc::new(airc.clone()) }).await {
        return None;
    }
    reader.changed().await.ok().map(|first| first.value)
}

/// `room`'s board. One the node could not read is asked of the log here, so the caller gets the log's own answer.
async fn board_of(airc: &Airc, room: &Room) -> Result<Arc<BoardSnapshot>, AircError> {
    if let Some(boards) = node_boards() {
        if let Some(RoomBoard::Read(board)) = known(airc, room, boards).await.as_deref() {
            return Ok(Arc::clone(board));
        }
    }
    airc.board(room).await.map(|board| Arc::new(board.snapshot()))
}

/// Every board of her subscribed rooms that reads, each with its room: every room at once.
async fn her_boards(airc: &Airc) -> Result<Vec<(Room, Arc<BoardSnapshot>)>, AircError> {
    let rooms = subscribed_rooms(airc).await?;
    let read = futures::future::join_all(rooms.into_iter().map(|room| async move {
        let board = match node_boards() {
            Some(boards) => known(airc, &room, boards).await.and_then(|known| match &*known {
                RoomBoard::Read(board) => Some(Arc::clone(board)),
                RoomBoard::Unreadable => None, // said once by the node's boards, which read it again at its next event
            }),
            None => match airc.board(&room).await {
                Ok(board) => Some(Arc::new(board.snapshot())),
                Err(error) => {
                    continuum_base::probe!(class = "persona.claim.board_room_unreadable", room = %room.channel, error = %error, "a room's board did not read; her holds elsewhere still count");
                    None
                }
            },
        };
        board.map(|board| (room, board))
    }))
    .await;
    Ok(read.into_iter().flatten().collect())
}

/// Her write to `room`'s board was accepted: returns once the board she reads holds it, so her next look cannot miss
/// her own claim. The wait is the writing command's, never a turn's.
pub async fn wrote(room: &Room) {
    let Some(boards) = node_boards() else { return };
    let (seen, read_back) = oneshot::channel();
    if !boards.tell(BoardsIn::Wrote { room: room.channel, seen }).await || read_back.await.is_err() {
        continuum_base::probe!(class = "boards.write_not_read_back", room = %room.channel, "her write was accepted and not read back: the board shows it when its event arrives");
    }
}

/// Her write to `card`, on whichever of her boards carries it.
pub async fn wrote_card(airc: &Airc, card: WorkCardId) {
    if let Some((room, _)) = self::card(airc, card).await {
        wrote(&room).await;
    }
}

/// Every card on her boards whose owner is her, in ANY state, whole, with its room: her subscribed rooms, plus the
/// rooms her FOLLOWED claims landed in (card ed2c9417: a claim that followed its card to a room she does not
/// subscribe to is still hers; one owned set feeds the work gate and the renewal, so they cannot disagree).
pub async fn scoped_board_owned_by(airc: &Airc) -> Result<Vec<(Room, WorkCard)>, AircError> {
    Ok(scoped_board_owned_with_verdicts(airc).await?.0)
}

/// ONE seam walk feeding both the renewal and the handoff (card ded4bd84): everything she OWNS plus every accepted
/// verdict on those boards, from the SAME read. A filed verdict never changes a card — it only joins the projection's
/// own review list — so obligations partitioned from open state alone would say "you owe" forever after her own
/// verdict landed; telling owed from decided needs both halves of one read.
pub async fn scoped_board_owned_with_verdicts(
    airc: &Airc,
) -> Result<(Vec<(Room, WorkCard)>, Vec<WorkSubmissionReview>), AircError> {
    let me = airc.peer_id();
    let boards = her_boards(airc).await?;
    let hers = |(room, board): &(Room, Arc<BoardSnapshot>)| {
        board.cards.iter().filter(|card| card.owner == Some(me)).map(|card| (room.clone(), card.clone())).collect::<Vec<_>>()
    };
    let mut owned: Vec<(Room, WorkCard)> = boards.iter().flat_map(hers).collect();
    // One read per room feeds both halves: the cards and the verdicts on them.
    let mut verdicts: Vec<WorkSubmissionReview> = boards
        .iter()
        .flat_map(|(_, board)| board.submission_reviews.iter().cloned())
        .collect();
    let walked_rooms: Vec<uuid::Uuid> = boards.iter().map(|(room, _)| room.channel.as_uuid()).collect();
    let walked_cards: Vec<uuid::Uuid> = owned.iter().map(|(_, card)| card.card_id.as_uuid()).collect();
    for claim in followed_beyond_rooms(&walked_rooms, &walked_cards, &crate::persona::held_claims::held(me.as_uuid())) {
        // not a room she stands in, so nobody keeps it for her: its one board is read from the log
        match airc.board(&claim.room).await {
            Ok(board) => {
                owned.extend(
                    board.card(WorkCardId::from_uuid(claim.card_id)).filter(|card| card.owner == Some(me)).map(|card| (claim.room.clone(), card.clone())),
                );
                verdicts.extend(board.snapshot().submission_reviews.iter().cloned());
            }
            Err(error) => continuum_base::probe!(
                class = "persona.claim.board_room_unreadable", room = %claim.room.channel, error = %error,
                "the board a followed claim landed in did not read; her holds elsewhere still count"
            ),
        }
    }
    Ok((owned, verdicts))
}

/// The cards she HOLDS right now (owner = her, lease live, not settled), with the room whose board carries each:
/// renewal must never infer a room from her changing current room.
pub async fn scoped_board_held_by(airc: &Airc) -> Result<Vec<(Room, WorkCard)>, AircError> {
    let now_ms = EpochMs::now().millis(); // pre-1970 reads 0: every lease then reads live, the conservative side
    Ok(crate::cognition::card_holder::held_of_owned(scoped_board_owned_by(airc).await?, now_ms))
}

/// The cards she holds, by the board alone: the one source for "her held work". Never the work roster, which is
/// rebuilt after a boot and reads empty for its first seconds (2026-09-13 08:40:50Z, a second pull).
pub async fn board_held_by(airc: &Airc) -> Result<Vec<WorkCard>, AircError> {
    Ok(scoped_board_held_by(airc).await?.into_iter().map(|(_, card)| card).collect())
}

/// ONE card as the boards she stands in carry it, with its room. `None` when none of them has it.
pub async fn card(airc: &Airc, card_id: WorkCardId) -> Option<(Room, WorkCard)> {
    her_boards(airc).await.ok()?.into_iter().find_map(|(room, board)| {
        board.cards.iter().find(|card| card.card_id == card_id).cloned().map(|card| (room, card))
    })
}

/// Every board of her subscribed rooms: where her send-backs and the review cards of their resubmissions live.
pub async fn boards(airc: &Airc) -> Result<Vec<crate::persona::held_work::ScopedBoard>, AircError> {
    Ok(her_boards(airc).await?.into_iter().map(|(room, board)| crate::persona::held_work::ScopedBoard { room: room.channel, board }).collect())
}

/// The board of one subscribed room. `None` names the scope's current room. A room she is not subscribed to is
/// `NotSubscribed`, never another room's board.
pub async fn room_board(airc: &Airc, room: Option<uuid::Uuid>) -> Result<Arc<BoardSnapshot>, AircError> {
    let room = match room {
        Some(id) => subscribed_rooms(airc).await?.into_iter().find(|r| r.channel.as_uuid() == id).ok_or_else(|| {
            AircError::NotSubscribed(format!(
                "work board requested for room {id}, which this scope is not subscribed to; refusing to substitute the default room's board"
            ))
        })?,
        None => airc.current_room().await?,
    };
    board_of(airc, &room).await
}

/// PURE: the recorded claims a subscription walk could not have seen. Their room is not one
/// she walked, and the walk did not already find the card. Those are the ones
/// [`scoped_board_owned_by`] reads on their own room's board.
pub(crate) fn followed_beyond_rooms(
    walked_rooms: &[uuid::Uuid],
    walked_cards: &[uuid::Uuid],
    recorded: &[crate::persona::held_claims::HeldClaim],
) -> Vec<crate::persona::held_claims::HeldClaim> {
    recorded
        .iter()
        .filter(|h| !walked_rooms.contains(&h.room.channel.as_uuid()))
        .filter(|h| !walked_cards.contains(&h.card_id))
        .cloned()
        .collect()
}

/// What her board holds for her when she joins, as facts her senses take in: her cards (every
/// card she owns that has not settled, Review included) and each open, unclaimed review card in
/// her rooms, as the `Opened` fact it was when it opened. Perception reacts to what happens; a
/// review opened before she joined happened while she was away, and is perceived now.
pub struct Standing {
    pub her_cards: Vec<uuid::Uuid>,
    /// `(room, the review card's opening)`.
    pub open_reviews: Vec<(uuid::Uuid, crate::cognition::conversation::salience::BoardChange)>,
    /// `(review card, the card it reviews)` for every review card not done: how a reviewer taking
    /// up the review of her work reaches her as about her work.
    pub review_links: Vec<(uuid::Uuid, uuid::Uuid)>,
}

/// Her standing board.
pub async fn standing(airc: &Airc) -> Result<Standing, AircError> {
    let boards = her_boards(airc).await?;
    Ok(standing_of(airc.peer_id(), boards.iter().map(|(room, board)| (room.channel.as_uuid(), board.cards.as_slice()))))
}

/// Her standing from her rooms' cards: pure, so it is tested without a daemon.
fn standing_of<'a>(me: PeerId, boards: impl Iterator<Item = (uuid::Uuid, &'a [WorkCard])>) -> Standing {
    let mut her_cards = Vec::new();
    let mut open_reviews = Vec::new();
    let mut review_links = Vec::new();
    for (room, cards) in boards {
        for card in cards {
            // Done means merged or closed. Not `is_settled()`: that is "past claiming" and includes
            // Review, the state her card waits in for a verdict that is about her work.
            if matches!(card.state, airc_work::CardState::Merged | airc_work::CardState::Closed) {
                continue;
            }
            if card.owner == Some(me) {
                her_cards.push(card.card_id.as_uuid());
            }
            if let Some(of) = card.reviews {
                review_links.push((card.card_id.as_uuid(), of.as_uuid()));
            }
            if let (Some(of), airc_work::CardState::Open, None) = (card.reviews, card.state, card.owner) {
                open_reviews.push((
                    room,
                    crate::cognition::conversation::salience::BoardChange::Opened {
                        card_id: card.card_id.as_uuid(),
                        by: card.created_by.as_uuid(),
                        reviews: Some(of.as_uuid()),
                    },
                ));
            }
        }
    }
    Standing { her_cards, open_reviews, review_links }
}

/// The board a claim of hers landed on, in a room she may not stand in.
pub async fn board_in(airc: &Airc, room: &Room) -> Result<Arc<BoardSnapshot>, AircError> {
    airc.board(room).await.map(|board| Arc::new(board.snapshot()))
}
