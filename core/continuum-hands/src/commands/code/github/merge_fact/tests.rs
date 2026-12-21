use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use airc_work::BoardSnapshot;

use super::*;
use crate::commands::code::github::card_verdict::{BoardsUnread, MergeUnrecorded, ReviewGap};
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

fn passed() -> LinkedReview {
    LinkedReview::Passed { card: Uuid::from_u128(CARD), reviewer: Uuid::from_u128(REVIEWER) }
}

fn request() -> GithubPrMergeParams {
    GithubPrMergeParams { repo: None, number: 7, method: None }
}

/// GitHub as the flow sees it: a merge asked for lands as `on_land` reads back, and every later read sees it.
struct Github {
    head: Mutex<PrAtHead>,
    back: Mutex<ReadBack>,
    on_land: ReadBack,
    lands: AtomicU32,
}

impl Github {
    fn new(judged: PrAtHead, on_land: ReadBack) -> Self {
        Self { head: Mutex::new(judged), back: Mutex::new(ReadBack::Open), on_land, lands: AtomicU32::new(0) }
    }

    /// A queued merge lands, as GitHub would after the call that asked for it returned.
    fn lands_later(&self, back: ReadBack) {
        self.head.lock().expect("test: head").state = GithubPrState::Merged;
        *self.back.lock().expect("test: back") = back;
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
        *self.back.lock().expect("test: back") = self.on_land.clone();
        Ok(())
    }

    async fn read_back(&self) -> Result<ReadBack, GhRunError> {
        Ok(self.back.lock().expect("test: back").clone())
    }
}

/// The card's board: refuses its first write when asked to, and publishes nothing for a card already merged.
#[derive(Default)]
struct Board {
    merged: AtomicBool,
    refuse_next: AtomicBool,
    publishes: AtomicU32,
}

#[async_trait::async_trait]
impl CardBoards for Board {
    async fn boards(&self, _ctx: &Ctx) -> Result<Vec<Arc<BoardSnapshot>>, BoardsUnread> {
        Ok(Vec::new())
    }

    async fn record_merged(&self, _ctx: &Ctx, merged: &MergedPr<'_>) -> Result<MergeRecorded, MergeUnrecorded> {
        assert_eq!((merged.card, merged.repo, merged.number), (Uuid::from_u128(CARD), "acme/widgets", 7), "the fact names the card, repo and PR judged");
        if self.merged.load(Ordering::SeqCst) {
            return Ok(MergeRecorded::AlreadyRecorded);
        }
        if self.refuse_next.swap(false, Ordering::SeqCst) {
            return Err(MergeUnrecorded::Unread(BoardsUnread::NoRoster));
        }
        self.publishes.fetch_add(1, Ordering::SeqCst);
        self.merged.store(true, Ordering::SeqCst);
        Ok(MergeRecorded::Recorded)
    }
}

async fn ask(github: &Github, board: &Board, review: LinkedReview) -> Result<GithubPrMergeResult, CommandError> {
    land_and_record(github, board, &Ctx::default(), &request(), github.judged(), review).await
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
    assert_eq!(first.landing, GithubMergeLanding::Landed);
    assert!(matches!(first.board, GithubMergeBoard::Unrecorded { card: c, .. } if c == card()), "a refused write is said, never swallowed: {:?}", first.board);

    let second = ask(&github, &board, passed()).await.expect("test: the repair");
    assert_eq!((second.landing, second.board), (GithubMergeLanding::AlreadyMerged, GithubMergeBoard::Recorded { card: card() }));
    let third = ask(&github, &board, passed()).await.expect("test: a third ask");
    assert_eq!(third.board, GithubMergeBoard::AlreadyRecorded { card: card() });
    assert_eq!((github.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (1, 1), "one merge, one fact");
}

// what this catches: `gh pr merge` answering success for a merge a queue holds, read as merged, so the card is
// recorded merged while the pull request is still open; then the queued merge landing and never being recorded.
#[tokio::test]
async fn a_queued_merge_is_recorded_only_once_it_lands() {
    let github = Github::new(open_at(sha('c')), ReadBack::Open);
    let board = Board::default();
    let queued = ask(&github, &board, passed()).await.expect("test: the merge is queued");
    assert_eq!((queued.landing, queued.board), (GithubMergeLanding::Queued, GithubMergeBoard::Pending { card: card() }));
    assert_eq!(board.publishes.load(Ordering::SeqCst), 0);

    github.lands_later(merged(sha('c')));
    let landed = ask(&github, &board, passed()).await.expect("test: the queue landed it");
    assert_eq!((landed.landing, landed.board), (GithubMergeLanding::AlreadyMerged, GithubMergeBoard::Recorded { card: card() }));
    assert_eq!(github.lands.load(Ordering::SeqCst), 1, "a landed merge is recorded, never merged again");
}

// what this catches: a fact recorded for a head nobody reviewed: GitHub merging a head pushed after the review (or a
// base other than the one judged), or an already merged pull request whose review does not cover its head.
#[tokio::test]
async fn no_fact_is_recorded_for_a_head_or_base_the_review_did_not_cover() {
    let github = Github::new(open_at(sha('c')), merged(sha('d')));
    let board = Board::default();
    let replaced = ask(&github, &board, passed()).await.expect("test: the merge landed elsewhere");
    assert!(matches!(&replaced.board, GithubMergeBoard::Diverged { merged_head, .. } if *merged_head == sha('d').to_string()), "{:?}", replaced.board);
    let rebased = Github::new(open_at(sha('c')), ReadBack::Merged { head: sha('c'), base: "release".into(), at_ms: 1 });
    assert!(matches!(ask(&rebased, &board, passed()).await.expect("test: landed").board, GithubMergeBoard::Diverged { .. }));
    assert_eq!(board.publishes.load(Ordering::SeqCst), 0);

    let merged_before = Github::new(PrAtHead { state: GithubPrState::Merged, ..open_at(sha('c')) }, merged(sha('c')));
    let gap = LinkedReview::Gap { card: card(), gap: ReviewGap::HeadMoved { reviewed: sha('a'), pr: sha('c') } };
    assert!(ask(&merged_before, &board, gap).await.is_err(), "an unreviewed merge is refused, not recorded");
    assert_eq!((merged_before.lands.load(Ordering::SeqCst), board.publishes.load(Ordering::SeqCst)), (0, 0));
}

// what this catches: the read back misread: an open or closed pull request read as merged, a merged one without its
// merge time accepted (the fact would carry a time GitHub never gave), or gh's jq projection drifting from the row.
#[test]
fn the_read_back_is_merged_only_with_its_head_and_time() {
    let head = "c".repeat(40);
    let row = |state: &str, at: &str| format!(r#"{{"state":"{state}","head":"{head}","base":"main","merged_at_ms":{at}}}"#);
    assert_eq!(read_back_of(&row("MERGED", "1797818000000")), Ok(merged(sha('c'))));
    assert_eq!(read_back_of(&row("OPEN", "null")), Ok(ReadBack::Open));
    assert_eq!(read_back_of(&row("CLOSED", "null")), Ok(ReadBack::Closed));
    assert!(read_back_of(&row("MERGED", "null")).is_err());
    assert_eq!(settle(None, &open_at(sha('c')), &ReadBack::Closed), None, "closed unmerged is no merge");
}
