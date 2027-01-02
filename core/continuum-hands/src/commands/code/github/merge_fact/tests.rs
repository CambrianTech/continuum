#![cfg(test)]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;

use airc_core::RoomId;
use airc_work::model::BranchName;
use airc_work::{SubmissionId, WorkReviewId};

use super::*;
use crate::commands::code::github::card_verdict::{BoardsUnread, MergeUnrecorded, ReviewGap, ScopedBoard};
use crate::commands::code::github::pr_head::{MergeState, Mergeable};

const CARD: u128 = 100;
const REVIEWER: u128 = 2;

fn sha(fill: char) -> GitObjectId {
    GitObjectId::new(std::iter::repeat(fill).take(40).collect::<String>()).expect("test: a commit id")
}

fn open_at(head: GitObjectId) -> PrAtHead {
    PrAtHead {
        number: 7,
        url: "https://github.com/acme/widgets/pull/7".into(),
        state: GithubPrState::Open,
        mergeable: Mergeable::Mergeable,
        merge_state: MergeState::Clean,
        base: "main".into(),
        head,
        checks: Vec::new(),
    }
}

fn merged(head: GitObjectId) -> ReadBack {
    ReadBack::Merged { head, base: "main".into(), at_ms: 1_797_818_000_000 }
}

fn approval_of(card: u128) -> Approval {
    Approval {
        room: RoomId::from_u128(7),
        card: Uuid::from_u128(card),
        submission: SubmissionId::from_u128(50 + card),
        head: sha('c'),
        base: BranchName::new("main").expect("test: a branch"),
        review: WorkReviewId::from_u128(60 + card),
        reviewer: Uuid::from_u128(REVIEWER),
    }
}

fn passed() -> LinkedReview {
    LinkedReview::Passed(vec![approval_of(CARD)])
}

fn request() -> GithubPrMergeParams {
    GithubPrMergeParams { repo: None, number: 7, method: None }
}

/// GitHub as the flow sees it: a merge asked for lands as `on_land` reads back, and every later read sees it.
struct Github {
    head: Mutex<PrAtHead>,
    back: Mutex<Option<ReadBack>>,
    on_land: ReadBack,
    lands: AtomicU32,
    /// GitHub refuses the next read back, as its budget or the network can after a merge landed.
    refuse_read: AtomicBool,
}

impl Github {
    fn new(judged: PrAtHead, on_land: ReadBack) -> Self {
        Self { head: Mutex::new(judged), back: Mutex::new(Some(ReadBack::Open)), on_land, lands: AtomicU32::new(0), refuse_read: AtomicBool::new(false) }
    }

    /// A queued merge lands, as GitHub would after the call that asked for it returned.
    fn lands_later(&self, back: ReadBack) {
        self.head.lock().expect("test: head").state = GithubPrState::Merged;
        *self.back.lock().expect("test: back") = Some(back);
    }

    fn judged(&self) -> PrAtHead {
        self.head.lock().expect("test: head").clone()
    }
}

#[async_trait::async_trait]
impl PullRequest for Github {
    async fn at_head(&self) -> Result<PrAtHead, GhRunError> {
        Ok(self.judged())
    }

    async fn land(&self, _judged: &PrAtHead, _method: GithubMergeMethod) -> Result<(), GhRunError> {
        self.lands.fetch_add(1, Ordering::SeqCst);
        if matches!(self.on_land, ReadBack::Merged { .. }) {
            self.head.lock().expect("test: head").state = GithubPrState::Merged;
        }
        *self.back.lock().expect("test: back") = Some(self.on_land.clone());
        Ok(())
    }

    async fn read_back(&self) -> Result<Option<ReadBack>, GhRunError> {
        if self.refuse_read.swap(false, Ordering::SeqCst) {
            return Err(GhRunError::Throttled { args: "pr view".into(), reason: "the shared budget".into(), retry_after_secs: 9 });
        }
        Ok(self.back.lock().expect("test: back").clone())
    }
}

/// The cards' board: refuses its first write when asked to, and publishes nothing for a card already merged.
#[derive(Default)]
struct Board {
    merged: Mutex<Vec<Uuid>>,
    refuse_next: AtomicBool,
    publishes: AtomicU32,
}

#[async_trait::async_trait]
impl CardBoards for Board {
    async fn boards(&self, _ctx: &Ctx) -> Result<Vec<ScopedBoard>, BoardsUnread> {
        Ok(Vec::new())
    }

    async fn record_merged(&self, _ctx: &Ctx, merge: &ApprovedMerge) -> Result<MergeRecorded, MergeUnrecorded> {
        assert_eq!((merge.repo.as_str(), merge.number), ("acme/widgets", 7), "the fact names the repo and PR judged");
        let card = merge.card_id.as_uuid();
        let mut done = self.merged.lock().expect("test: merged");
        if done.contains(&card) {
            return Ok(MergeRecorded::AlreadyRecorded);
        }
        if self.refuse_next.swap(false, Ordering::SeqCst) {
            return Err(MergeUnrecorded::Unread(BoardsUnread::NoRoster));
        }
        self.publishes.fetch_add(1, Ordering::SeqCst);
        done.push(card);
        Ok(MergeRecorded::Published { event: airc_core::EventId::from_u128(1) })
    }

    async fn holding(&self, _ctx: &Ctx, _card: Uuid) -> Result<Option<Uuid>, BoardsUnread> {
        Ok(None)
    }

    async fn holder(&self, _ctx: &Ctx, card: Uuid) -> Result<super::super::card_verdict::CardHolder, BoardsUnread> {
        Err(BoardsUnread::NoSuchCard(card))
    }
}

async fn ask(github: &Github, board: &Board, review: LinkedReview) -> Result<GithubPrMergeResult, CommandError> {
    Merging { pull: github, boards: board, ctx: &Ctx::default(), request: &request() }.land_and_record(github.judged(), review).await
}

fn card() -> Uuid {
    Uuid::from_u128(CARD)
}

// what this catches (2026-12-21, #6412): a resident's merge that never reaches its card, and the repair of one that
// did not (the board refused the write, or the process died after the land) merging the pull request a second time or
// publishing the fact twice.
#[tokio::test]
async fn a_merge_reaches_its_card_once_and_asking_again_records_it_without_merging_again() {
    let github = Github::new(open_at(sha('c')), merged(sha('c')));
    let board = Board { refuse_next: AtomicBool::new(true), ..Board::default() };
    let first = ask(&github, &board, passed()).await.expect("test: the merge lands");
    assert_eq!(first.landing, GithubMergeLanding::Landed { method: GithubMergeMethod::Squash });
    assert!(matches!(first.cards.as_slice(), [GithubMergeCard::Unrecorded { card: c, .. }] if *c == card()), "a refused write is said, never swallowed: {:?}", first.cards);

    let second = ask(&github, &board, passed()).await.expect("test: the repair");
    assert_eq!((second.landing, second.cards), (GithubMergeLanding::AlreadyMerged, vec![GithubMergeCard::Recorded { card: card() }]));
    let third = ask(&github, &board, passed()).await.expect("test: a third ask");
    assert_eq!(third.cards, vec![GithubMergeCard::AlreadyRecorded { card: card() }]);
    assert_eq!((github.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (1, 1), "one merge, one fact");
}

// what this catches (Fable's review of #6498): the merge landed and the read after it refused, answered as a failed
// merge. She is told GitHub took it and why it was not read; asking again records it, and nothing merges twice.
#[tokio::test]
async fn a_merge_that_cannot_be_read_back_is_unconfirmed_never_failed() {
    let github = Github { refuse_read: AtomicBool::new(true), ..Github::new(open_at(sha('c')), merged(sha('c'))) };
    let board = Board::default();
    let first = ask(&github, &board, passed()).await.expect("test: the merge was taken");
    assert!(matches!(&first.landing, GithubMergeLanding::Unconfirmed { method: GithubMergeMethod::Squash, why } if why.contains("retry in 9 s")), "{:?}", first.landing);
    assert_eq!(first.cards, vec![GithubMergeCard::Pending { card: card() }]);
    assert_eq!(board.publishes.load(Ordering::SeqCst), 0, "nothing is recorded on a guess");

    let second = ask(&github, &board, passed()).await.expect("test: asked again");
    assert_eq!((second.landing, second.cards), (GithubMergeLanding::AlreadyMerged, vec![GithubMergeCard::Recorded { card: card() }]));
    assert_eq!((github.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (1, 1), "one merge, one fact");
}

// what this catches: `gh pr merge` answering success for a merge a queue holds, read as merged, so the card is
// recorded merged while the pull request is still open; then the queued merge landing and never being recorded.
#[tokio::test]
async fn a_queued_merge_is_recorded_only_once_it_lands() {
    let github = Github::new(open_at(sha('c')), ReadBack::Open);
    let board = Board::default();
    let queued = ask(&github, &board, passed()).await.expect("test: the merge is queued");
    assert_eq!((queued.landing, queued.cards), (GithubMergeLanding::Queued { method: GithubMergeMethod::Squash }, vec![GithubMergeCard::Pending { card: card() }]));
    assert_eq!(board.publishes.load(Ordering::SeqCst), 0);

    github.lands_later(merged(sha('c')));
    let landed = ask(&github, &board, passed()).await.expect("test: the queue landed it");
    assert_eq!((landed.landing, landed.cards), (GithubMergeLanding::AlreadyMerged, vec![GithubMergeCard::Recorded { card: card() }]));
    assert_eq!(github.lands.load(Ordering::SeqCst), 1, "a landed merge is recorded, never merged again");
}

// what this catches: a fact recorded for work nobody reviewed: GitHub merging a head pushed after the review, or into a
// branch other than the card's link targets, including on the retry, where the merged pull request's own base must not
// stand in for the approved one; and an already merged pull request whose review does not cover its head.
#[tokio::test]
async fn no_fact_is_recorded_for_a_head_or_base_the_approval_did_not_cover() {
    let board = Board::default();
    let replaced = Github::new(open_at(sha('c')), merged(sha('d')));
    let cards = ask(&replaced, &board, passed()).await.expect("test: the merge landed elsewhere").cards;
    assert!(matches!(cards.as_slice(), [GithubMergeCard::Diverged { merged_head, .. }] if *merged_head == sha('d').to_string()), "{cards:?}");

    // GitHub merged into another branch than the approved one (retargeted between the gate and the land): the read
    // back says so, and asking again on the merged pull request, whose own base is now that branch, still does.
    let elsewhere = ReadBack::Merged { head: sha('c'), base: "release".into(), at_ms: 1 };
    let raced = Github::new(open_at(sha('c')), elsewhere);
    for _ in 0..2 {
        let cards = ask(&raced, &board, passed()).await.expect("test: landed, then asked again").cards;
        assert!(matches!(cards.as_slice(), [GithubMergeCard::Diverged { merged_base, .. }] if merged_base == "release"), "{cards:?}");
    }
    assert_eq!(board.publishes.load(Ordering::SeqCst), 0);

    let merged_before = Github::new(PrAtHead { state: GithubPrState::Merged, ..open_at(sha('c')) }, merged(sha('c')));
    let gap = LinkedReview::Gap { card: card(), gap: ReviewGap::HeadMoved { reviewed: sha('a'), pr: sha('c') } };
    assert!(ask(&merged_before, &board, gap).await.is_err(), "an unreviewed merge is refused, not recorded");
    assert_eq!((merged_before.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (0, 0));
}

// what this catches (Codex on #6498): a pull request retargeted after its approval (same head, another base) merged
// into the unapproved branch before the read back could call it diverged: one approval off the PR's base, among
// others on it, refuses before any merge call.
#[tokio::test]
async fn a_pull_request_retargeted_since_its_approval_is_never_merged() {
    let board = Board::default();
    let retargeted = Github::new(PrAtHead { base: "release".into(), ..open_at(sha('c')) }, merged(sha('c')));
    assert!(ask(&retargeted, &board, passed()).await.is_err(), "one approval, another base");
    let on_release = Approval { base: BranchName::new("release").expect("test: a branch"), ..approval_of(200) };
    assert!(ask(&retargeted, &board, LinkedReview::Passed(vec![on_release, approval_of(CARD)])).await.is_err(), "mixed bases");
    assert_eq!((retargeted.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (0, 0), "no merge call");
}

// what this catches (Codex on #6498): only the first linked card recorded when several approved the merge.
#[tokio::test]
async fn every_card_that_approved_the_merge_is_recorded() {
    let github = Github::new(open_at(sha('c')), merged(sha('c')));
    let board = Board::default();
    let both = LinkedReview::Passed(vec![approval_of(CARD), approval_of(200)]);
    let cards = ask(&github, &board, both).await.expect("test: landed").cards;
    assert_eq!(cards, vec![GithubMergeCard::Recorded { card: card() }, GithubMergeCard::Recorded { card: Uuid::from_u128(200) }]);
    assert_eq!(board.publishes.load(Ordering::SeqCst), 2);
}

// what this catches: the read back misread: an open or closed pull request read as merged, a merged one without its
// merge time accepted (the fact would carry a time GitHub never gave), or gh's jq projection drifting from the row.
#[test]
fn the_read_back_is_merged_only_with_its_head_and_time() {
    let head = "c".repeat(40);
    let row = |state: &str, at: &str| format!(r#"{{"state":"{state}","head":"{head}","base":"main","merged_at_ms":{at}}}"#);
    let read = |state, at| read_back_of(&row(state, at)).expect("test: a readable row");
    assert_eq!(read("MERGED", "1797818000000"), Some(merged(sha('c'))));
    assert_eq!(read("OPEN", "null"), Some(ReadBack::Open));
    assert_eq!(read("CLOSED", "null"), None, "closed unmerged is no merge");
    assert!(matches!(read_back_of(&row("MERGED", "null")), Err(PrHeadUnread::NoMergeTime)));
}
