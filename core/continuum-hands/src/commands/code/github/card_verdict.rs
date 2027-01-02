//! The board's recorded verdict on a pull request: when a card links the PR, a merge needs a
//! PASSED review of the card's latest submission by someone other than its author, and that
//! submission must end at the PR's head. "Passed" comes only from recorded verdicts (card 5a94e88e),
//! never from a card's state; the rule is the one airc's merger applies (card 950b3093,
//! `airc-cli` `merger::review_gate`), so a resident's merge and the merger's agree.
//!
//! The boards come through a seam ([`CardBoards`]): hands cannot read a caller's boards (her airc
//! identity lives in the mind), so the layer above binds the reader at boot. The judgement is pure,
//! over facts reduced from the boards ([`linked_cards`] then [`verdict_at_head`]).

use std::sync::Arc;

use airc_core::RoomId;
use airc_work::model::BranchName;
use airc_work::{BoardSnapshot, GitObjectId, SubmissionId, WorkReviewId, WorkReviewOutcome};
use uuid::Uuid;

use crate::sdk_codegen::{CommandError, Ctx};

/// Why the caller's boards could not be read. A merge whose PR may carry a card is never judged
/// without them.
#[derive(Debug, thiserror::Error)]
pub enum BoardsUnread {
    #[error("this node has bound no board reader for the merge gate")]
    NotBound,
    #[error("this node has no live roster of identities to read boards as")]
    NoRoster,
    #[error("the caller acts as no airc identity on this node")]
    NoIdentity(#[source] CommandError),
    #[error("the boards could not be read")]
    Board(#[source] airc_lib::AircError),
    /// Not a vacant card: a card the caller's boards do not carry is one nothing is known of.
    #[error("none of the caller's boards carries card {0}")]
    NoSuchCard(Uuid),
}

/// Who holds a work card right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardHolder {
    /// No live claim is on it: unclaimed, its lease lapsed, or the card is settled.
    Vacant,
    By {
        /// The holder's identity, as the board authenticated her claim.
        who: Uuid,
        claim: Uuid,
        /// Whether she is a mind of this node: her record key is then this node's to read.
        resident: bool,
    },
}

/// One board, with the room whose board it is: a card's facts are true of the room they were read in.
#[derive(Debug, Clone)]
pub struct ScopedBoard {
    pub room: RoomId,
    pub board: Arc<BoardSnapshot>,
}

/// A linked card's passing review, with everything a merge must match for the board to record it: the room it was
/// read in, the submission reviewed, the head that submission ends at, and the branch the card's link targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub room: RoomId,
    pub card: Uuid,
    pub submission: SubmissionId,
    pub head: GitObjectId,
    pub base: BranchName,
    /// The review it passed on: the board records the merge only while its approval is still this review.
    pub review: WorkReviewId,
    pub reviewer: Uuid,
}

/// Why a confirmed merge's fact did not reach its card: the caller's identity was not at hand, or the board refused it
/// (`airc_lib::MergeUnrecorded`, typed). The merge stands; asking again records it while the card is what was approved.
#[derive(Debug, thiserror::Error)]
pub enum MergeUnrecorded {
    #[error(transparent)]
    Unread(#[from] BoardsUnread),
    #[error(transparent)]
    Board(#[from] airc_lib::MergeUnrecorded),
}

/// The boards the caller can read, every room she is subscribed to, and the one write the merge gate makes on them,
/// asked of the board as her: a confirmed merge recorded on a card that allowed it. Bound at boot by the layer that
/// holds her airc identity.
#[async_trait::async_trait]
pub trait CardBoards: Send + Sync {
    async fn boards(&self, ctx: &Ctx) -> Result<Vec<ScopedBoard>, BoardsUnread>;
    /// Ask the board, as the caller, to record `merge` (`airc_lib::Airc::record_approved_merge`: only while its card
    /// is still what was approved; asks at once publish one fact).
    async fn record_merged(&self, ctx: &Ctx, merge: &airc_lib::ApprovedMerge) -> Result<airc_lib::MergeRecorded, MergeUnrecorded>;
    /// The claim the caller holds on `card` right now, by her boards: `None` when she holds none (not hers, her
    /// lease lapsed, or the card is settled). Claiming a card again is another claim, with another id.
    async fn holding(&self, ctx: &Ctx, card: Uuid) -> Result<Option<Uuid>, BoardsUnread>;
    /// Who holds `card` right now, whoever she is, by the boards the caller reads. A card none of them
    /// carries is `NoSuchCard`, never `Vacant`.
    async fn holder(&self, ctx: &Ctx, card: Uuid) -> Result<CardHolder, BoardsUnread>;
}

/// A review's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerdictOutcome {
    Passed,
    Failed,
    Unknown,
}

/// One recorded review of a submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verdict {
    pub review: WorkReviewId,
    pub reviewer: Uuid,
    pub outcome: VerdictOutcome,
    /// The reviewer's signed clock: the latest review is the one that stands.
    pub at_ms: u64,
}

/// A card's latest submission and its reviews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Submitted {
    pub submission: SubmissionId,
    /// The commit its patch ends at; `None` for a submission made before heads were recorded.
    pub head: Option<GitObjectId>,
    pub author: Uuid,
    pub reviews: Vec<Verdict>,
}

/// A card that links the pull request, in the room it was read in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedCard {
    pub room: RoomId,
    pub card: Uuid,
    /// The branch the card's link targets: what the merge must land on.
    pub base: BranchName,
    /// Its newest submission; `None` when it has none.
    pub latest: Option<Submitted>,
}

/// Why a linked card's verdict does not cover the PR's head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewGap {
    NoSubmission,
    HeadUnrecorded,
    HeadMoved { reviewed: GitObjectId, pr: GitObjectId },
    NoIndependentReview,
    LatestReview(VerdictOutcome),
    /// The same card is on two boards: which room's card the merge is the work of cannot be said.
    OnTwoBoards { rooms: Vec<RoomId> },
}

impl std::fmt::Display for ReviewGap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSubmission => f.write_str("the card has no submission for a reviewer to judge"),
            Self::HeadUnrecorded => f.write_str("its latest submission predates recorded heads, so no verdict can be shown to cover the PR's head"),
            Self::HeadMoved { reviewed, pr } => write!(f, "the review covers {reviewed}, and the PR's head moved on to {pr}: the new head needs its own review"),
            Self::NoIndependentReview => f.write_str("no one but its author has reviewed the latest submission"),
            Self::LatestReview(outcome) => write!(f, "the latest independent review is {outcome:?}, not Passed"),
            Self::OnTwoBoards { rooms } => write!(f, "the card is on the boards of {} rooms, so the merge cannot be tied to one: {rooms:?}", rooms.len()),
        }
    }
}

/// What the boards say about merging the PR at its head.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedReview {
    /// No card links it: CI and mergeability alone decide.
    NotLinked,
    /// Every linked card's latest submission ends at the head and passed an independent review: each one's approval.
    Passed(Vec<Approval>),
    /// A linked card's verdict does not cover the head.
    Gap { card: Uuid, gap: ReviewGap },
}

fn outcome(outcome: WorkReviewOutcome) -> VerdictOutcome {
    match outcome {
        WorkReviewOutcome::Passed => VerdictOutcome::Passed,
        WorkReviewOutcome::Failed => VerdictOutcome::Failed,
        WorkReviewOutcome::Unknown => VerdictOutcome::Unknown,
    }
}

/// The cards on `boards` that link pull request `number` of `repo` (`owner/name`, compared as GitHub does, without
/// case), each in the room it was read in, with its newest submission and that submission's reviews. A card on two
/// boards is listed twice, so the verdict can refuse it.
pub fn linked_cards(boards: &[ScopedBoard], repo: &str, number: u64) -> Vec<LinkedCard> {
    let mut linked: Vec<LinkedCard> = Vec::new();
    for scoped in boards {
        let board = &scoped.board;
        for card in &board.cards {
            let Some(link) = card.pull_request.as_ref().filter(|pr| pr.number == number && pr.repo.as_str().eq_ignore_ascii_case(repo)) else {
                continue;
            };
            let latest = card.submissions.first().map(|newest| Submitted {
                submission: newest.submission_id,
                head: newest.head.commit().cloned(),
                author: newest.publisher.as_uuid(),
                reviews: board
                    .submission_reviews
                    .iter()
                    .filter(|review| review.submission_id == newest.submission_id)
                    .map(|review| Verdict { review: review.review_id, reviewer: review.reviewer.as_uuid(), outcome: outcome(review.outcome), at_ms: review.reviewed_at_ms })
                    .collect(),
            });
            linked.push(LinkedCard { room: scoped.room, card: card.card_id.as_uuid(), base: link.base.clone(), latest });
        }
    }
    linked
}

/// One card's approval at `head`: its latest independent review passed, at exactly `head`.
fn card_verdict(linked: &LinkedCard, head: &GitObjectId) -> Result<Approval, ReviewGap> {
    let submitted = linked.latest.as_ref().ok_or(ReviewGap::NoSubmission)?;
    let reviewed = submitted.head.as_ref().ok_or(ReviewGap::HeadUnrecorded)?;
    let standing = submitted
        .reviews
        .iter()
        .filter(|review| review.reviewer != submitted.author)
        .max_by_key(|review| review.at_ms)
        .ok_or(ReviewGap::NoIndependentReview)?;
    match standing.outcome {
        VerdictOutcome::Passed if reviewed == head => Ok(Approval {
            room: linked.room,
            card: linked.card,
            submission: submitted.submission,
            head: reviewed.clone(),
            base: linked.base.clone(),
            review: standing.review,
            reviewer: standing.reviewer,
        }),
        VerdictOutcome::Passed => Err(ReviewGap::HeadMoved { reviewed: reviewed.clone(), pr: head.clone() }),
        other => Err(ReviewGap::LatestReview(other)),
    }
}

/// What the linked cards say about merging at `head`: the first card that is on two boards or whose verdict does not
/// cover it, else every card's approval, else that no card links the PR.
pub fn verdict_at_head(cards: &[LinkedCard], head: &GitObjectId) -> LinkedReview {
    let mut approvals = Vec::with_capacity(cards.len());
    for linked in cards {
        let rooms: Vec<RoomId> = cards.iter().filter(|other| other.card == linked.card).map(|other| other.room).collect();
        if rooms.len() > 1 {
            return LinkedReview::Gap { card: linked.card, gap: ReviewGap::OnTwoBoards { rooms } };
        }
        match card_verdict(linked, head) {
            Ok(approval) => approvals.push(approval),
            Err(gap) => return LinkedReview::Gap { card: linked.card, gap },
        }
    }
    if approvals.is_empty() {
        LinkedReview::NotLinked
    } else {
        LinkedReview::Passed(approvals)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha(fill: char) -> GitObjectId {
        GitObjectId::new(std::iter::repeat(fill).take(40).collect::<String>()).expect("a commit id")
    }

    fn peer(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    const AUTHOR: u128 = 1;
    const REVIEWER: u128 = 2;
    const SUBMISSION: u128 = 50;

    fn main_branch() -> BranchName {
        BranchName::new("main").expect("a branch")
    }

    fn card_in(room: u128, card: u128, head: Option<GitObjectId>, reviews: Vec<Verdict>) -> LinkedCard {
        LinkedCard {
            room: RoomId::from_u128(room),
            card: peer(card),
            base: main_branch(),
            latest: Some(Submitted { submission: SubmissionId::from_u128(SUBMISSION + card), head, author: peer(AUTHOR), reviews }),
        }
    }

    fn card(head: Option<GitObjectId>, reviews: Vec<Verdict>) -> LinkedCard {
        card_in(7, 100, head, reviews)
    }

    /// A review whose id is its time, so an approval says which review it stands on.
    fn review(by: u128, outcome: VerdictOutcome, at_ms: u64) -> Verdict {
        Verdict { review: WorkReviewId::from_u128(u128::from(at_ms)), reviewer: peer(by), outcome, at_ms }
    }

    fn approval(room: u128, card: u128, head: &GitObjectId) -> Approval {
        Approval {
            room: RoomId::from_u128(room),
            card: peer(card),
            submission: SubmissionId::from_u128(SUBMISSION + card),
            head: head.clone(),
            base: main_branch(),
            review: WorkReviewId::from_u128(5),
            reviewer: peer(REVIEWER),
        }
    }

    // what this catches (card 5a94e88e): a merge allowed on anything but a recorded, independent
    // pass at the PR's exact head. Each gap the merger refuses on is refused here, the newest
    // independent review is the one that stands, and an unlinked PR is judged by CI alone.
    #[test]
    fn only_a_recorded_independent_pass_at_the_head_lets_a_linked_pr_merge() {
        let head = sha('c');
        assert_eq!(verdict_at_head(&[], &head), LinkedReview::NotLinked);
        let passed = card(Some(head.clone()), vec![review(REVIEWER, VerdictOutcome::Passed, 5)]);
        assert_eq!(verdict_at_head(&[passed], &head), LinkedReview::Passed(vec![approval(7, 100, &head)]));

        let gap = |linked: LinkedCard| match verdict_at_head(&[linked], &head) {
            LinkedReview::Gap { gap, .. } => gap,
            other => panic!("expected a gap, got {other:?}"),
        };
        assert_eq!(gap(LinkedCard { latest: None, ..card(None, Vec::new()) }), ReviewGap::NoSubmission);
        assert_eq!(gap(card(None, vec![review(REVIEWER, VerdictOutcome::Passed, 5)])), ReviewGap::HeadUnrecorded);
        assert_eq!(gap(card(Some(head.clone()), vec![review(AUTHOR, VerdictOutcome::Passed, 5)])), ReviewGap::NoIndependentReview, "her own pass is not a review");
        assert_eq!(
            gap(card(Some(sha('a')), vec![review(REVIEWER, VerdictOutcome::Passed, 5)])),
            ReviewGap::HeadMoved { reviewed: sha('a'), pr: head.clone() },
            "a pass covers the head it read, not a later push"
        );
        assert_eq!(
            gap(card(Some(head.clone()), vec![review(REVIEWER, VerdictOutcome::Passed, 5), review(3, VerdictOutcome::Failed, 9)])),
            ReviewGap::LatestReview(VerdictOutcome::Failed),
            "a newer failing review stands over an older pass"
        );
        let twice = card(Some(head.clone()), vec![review(REVIEWER, VerdictOutcome::Passed, 5), review(REVIEWER, VerdictOutcome::Passed, 9)]);
        let newest = Approval { review: WorkReviewId::from_u128(9), ..approval(7, 100, &head) };
        assert_eq!(verdict_at_head(&[twice], &head), LinkedReview::Passed(vec![newest]), "the board records a merge on the approval that stands, the newest pass");
    }

    // what this catches (Codex on #6498): every linked card is judged and every one that passed is approved, each with
    // its own room and submission, so the merge is recorded on all of them; one unreviewed card still refuses it.
    #[test]
    fn every_linked_card_must_pass_and_each_carries_its_own_approval() {
        let head = sha('c');
        let passes = |room, card| card_in(room, card, Some(head.clone()), vec![review(REVIEWER, VerdictOutcome::Passed, 5)]);
        assert_eq!(
            verdict_at_head(&[passes(7, 100), passes(8, 200)], &head),
            LinkedReview::Passed(vec![approval(7, 100, &head), approval(8, 200, &head)])
        );
        let unreviewed = card_in(8, 200, Some(head.clone()), Vec::new());
        assert_eq!(verdict_at_head(&[passes(7, 100), unreviewed], &head), LinkedReview::Gap { card: peer(200), gap: ReviewGap::NoIndependentReview });
    }

    // what this catches (Codex on #6498): one card id on two rooms' boards read as one card, so the merge is recorded in
    // whichever room was read first, possibly against work that is not this merge's.
    #[test]
    fn a_card_on_two_boards_is_refused_as_ambiguous() {
        let head = sha('c');
        let passes = |room| card_in(room, 100, Some(head.clone()), vec![review(REVIEWER, VerdictOutcome::Passed, 5)]);
        let rooms = vec![RoomId::from_u128(7), RoomId::from_u128(8)];
        assert_eq!(verdict_at_head(&[passes(7), passes(8)], &head), LinkedReview::Gap { card: peer(100), gap: ReviewGap::OnTwoBoards { rooms } });
    }
}
