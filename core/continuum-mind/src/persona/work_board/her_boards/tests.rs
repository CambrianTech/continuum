#![cfg(test)]
use super::*;
use tempfile::TempDir;

fn card(owner: Option<PeerId>, expires_at_ms: Option<u64>) -> WorkCard {
    WorkCard {
        card_id: WorkCardId::new(),
        repo: airc_work::RepoId::new("acme/continuum").expect("valid repo id in fixture"),
        title: "t".to_string(),
        body: None,
        priority: airc_work::Priority::P2,
        lane_id: None,
        state: airc_work::CardState::InProgress,
        owner,
        claim_provenance: None,
        claim_id: owner.map(|_| airc_work::ClaimId::new()),
        claim_expires_at_ms: expires_at_ms,
        last_heartbeat_at_ms: None,
        pull_request: None,
        created_by: PeerId::new(),
        created_at_ms: 1,
        updated_at_ms: 1,
        reviews: None,
        submissions: Vec::new(),
        last_submission_rejection: None,
    }
}

// what this catches (card ed2c9417, Kimi 2026-10-06): a claim she holds on a room she
// does not subscribe to, renewed by the followed path but invisible to the work gate,
// so she read no_held_work and made a new review card every turn. Only a record whose
// room she did NOT walk, and whose card the walk did not find, is read on its own board.
#[test]
fn a_followed_claim_outside_her_rooms_joins_the_owned_walk_once() {
    let home = TempDir::new().expect("tempdir");
    let room = |name: &str| airc_lib::Room::from_name(home.path(), name).expect("a room");
    let claim = |room_name: &str, card: u128| crate::persona::held_claims::HeldClaim {
        room: room(room_name),
        card_id: uuid::Uuid::from_u128(card),
        claim_id: uuid::Uuid::from_u128(card + 0x1000),
        recorded_at_ms: 1,
        refusals: 0,
    };
    let walked_rooms = vec![room("academy").channel.as_uuid()];
    let recorded = vec![
        claim("org-room", 1), // her review card's room, not walked: read it
        claim("academy", 2),      // a walked room: the walk already saw it
        claim("org-room", 3), // not walked, but the walk found the card: no second read
    ];
    let walked_cards = vec![uuid::Uuid::from_u128(3)];
    let beyond = followed_beyond_rooms(&walked_rooms, &walked_cards, &recorded);
    assert_eq!(beyond.len(), 1, "{beyond:?}");
    assert_eq!(beyond[0].card_id, uuid::Uuid::from_u128(1));
}

// what this catches (the M5, 2026-12-01 07:30-07:44Z: two acts in 15 minutes while reviews sat
// open): a review card opened before she joined never perceived, because perception reacts only
// to what happens. Her standing board yields her cards, Review included, and each open unclaimed
// review card as the `Opened` fact it was; a claimed review card, an ordinary card and a settled
// review card yield none.
#[test]
fn her_standing_board_holds_her_cards_and_the_open_reviews_she_was_away_for() {
    use crate::cognition::conversation::salience::BoardChange;
    let me = PeerId::new();
    let room = uuid::Uuid::from_u128(7);
    let mut mine = card(Some(me), None);
    mine.state = airc_work::CardState::Review;
    let teammates = card(Some(PeerId::new()), None);
    let mut open_review = card(None, None);
    open_review.state = airc_work::CardState::Open;
    open_review.reviews = Some(teammates.card_id);
    let mut claimed_review = open_review.clone();
    claimed_review.card_id = WorkCardId::new();
    claimed_review.owner = Some(PeerId::new());
    let mut settled_review = open_review.clone();
    settled_review.card_id = WorkCardId::new();
    settled_review.state = airc_work::CardState::Closed;
    let cards = vec![mine.clone(), teammates.clone(), open_review.clone(), claimed_review, settled_review];
    let standing = standing_of(me, std::iter::once((room, cards.as_slice())));
    assert_eq!(standing.her_cards, vec![mine.card_id.as_uuid()]);
    assert_eq!(
        standing.open_reviews,
        vec![(room, BoardChange::Opened { card_id: open_review.card_id.as_uuid(), by: open_review.created_by.as_uuid(), reviews: Some(teammates.card_id.as_uuid()) })]
    );
}
