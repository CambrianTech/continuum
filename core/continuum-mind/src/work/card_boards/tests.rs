use airc_lib::{ClaimWorkCard, CreateWorkCard, LinkCardPullRequest, Priority, Room};
use airc_work::model::BranchName;
use airc_work::{GitObjectId, RepoId, SubmissionId};
use continuum_hands::commands::code::github::card_verdict::Approval;
use uuid::Uuid;

use super::*;

/// A card on a real local board, claimed, submitted at head `c…`, and linked to acme/widgets#7 into `canary`, with the
/// approval a passing review of that submission gives.
struct Linked {
    _home: tempfile::TempDir,
    airc: Arc<Airc>,
    room: Room,
    card: WorkCardId,
    approval: Approval,
}

fn canary() -> BranchName {
    BranchName::new("canary").expect("test: a branch")
}

async fn linked_and_approved(name: &str) -> Linked {
    let home = tempfile::tempdir().expect("test: a home");
    let airc = Arc::new(Airc::open_with_wire_root_for_test(home.path(), home.path()).await.expect("test: a local airc scope"));
    let room = airc.join(name).await.expect("test: the room");
    let repo = RepoId::new("acme/widgets").expect("test: a repo");
    let card = airc.create_work_card(CreateWorkCard::new(repo.clone(), "work with a PR", Priority::P1)).await.expect("test: the card");
    let claim = airc.claim_work_card(ClaimWorkCard { card_id: card, ttl_ms: 600_000 }).await.expect("test: the claim");
    let submission = SubmissionId::new();
    let head = GitObjectId::new("c".repeat(40)).expect("test: a commit");
    let artifact = airc_work::SubmissionArtifact { hash: airc_blobs::ContentHash::from_bytes(b"patch"), size_bytes: 5, mime: Some("text/x-patch".into()) };
    airc.submit_work_in(&room, airc_lib::SubmitWork {
        submission_id: submission,
        card_id: card,
        claim_id: claim,
        instance: "ordinary".into(),
        base_sha: GitObjectId::new("a".repeat(40)).expect("test: a commit"),
        head: head.clone(),
        artifact,
    })
    .await
    .expect("test: the submission");
    let pull_request = PullRequestRef { repo, number: 7, head: BranchName::new("work").expect("test: a branch"), base: canary() };
    airc.link_card_pull_request(LinkCardPullRequest { card_id: card, pull_request }).await.expect("test: the link");
    let approval = Approval { room: room.channel, card: card.as_uuid(), submission, head, base: canary(), reviewer: Uuid::from_u128(2) };
    Linked { _home: home, airc, room, card, approval }
}

fn merged(approval: &Approval) -> MergedPr<'_> {
    MergedPr { approval, repo: "acme/widgets", number: 7, at_ms: 1_797_818_000_000 }
}

async fn reads_merged(linked: &Linked) -> bool {
    linked.airc.work_board_in(&linked.room).await.expect("test: the board").card(linked.card).is_some_and(|card| card.state == CardState::Merged)
}

// what this catches (Codex on #6498): two asks to record one merge at once (a repeated pr-merge, two sessions of one
// mind) each reading the card unmerged and each publishing the fact.
#[tokio::test]
async fn asks_at_once_publish_one_merge_fact() {
    let linked = linked_and_approved("merge-fact-once").await;
    let fact = merged(&linked.approval);
    let asks = futures::future::join_all((0..4).map(|_| record_merged_as(&linked.airc, &fact))).await;
    let recorded = asks.iter().filter(|ask| matches!(ask, Ok(MergeRecorded::Recorded))).count();
    let already = asks.iter().filter(|ask| matches!(ask, Ok(MergeRecorded::AlreadyRecorded))).count();
    assert_eq!((recorded, already), (1, 3), "{asks:?}");
    assert!(reads_merged(&linked).await);
}

// what this catches (Codex on #6498): a merge recorded on a card that is no longer the work it approved (a newer
// submission landed while gh merged, the link retargeted to another branch), or on a card in a room she does not stand
// in; and a stale approval answered "already recorded" because the card merged for other work.
#[tokio::test]
async fn a_card_that_changed_since_its_approval_records_nothing() {
    let linked = linked_and_approved("merge-fact-changed").await;
    let stale = Approval { submission: SubmissionId::new(), ..linked.approval.clone() };
    assert!(matches!(record_merged_as(&linked.airc, &merged(&stale)).await, Err(MergeUnrecorded::Superseded { .. })));
    let retargeted = Approval { base: BranchName::new("main").expect("test: a branch"), ..linked.approval.clone() };
    assert!(matches!(record_merged_as(&linked.airc, &merged(&retargeted)).await, Err(MergeUnrecorded::Unlinked { .. })));
    let elsewhere = Approval { room: airc_core::RoomId::from_u128(9), ..linked.approval.clone() };
    assert!(matches!(record_merged_as(&linked.airc, &merged(&elsewhere)).await, Err(MergeUnrecorded::RoomNotHers { .. })));
    assert!(!reads_merged(&linked).await, "nothing was recorded");

    assert!(matches!(record_merged_as(&linked.airc, &merged(&linked.approval)).await, Ok(MergeRecorded::Recorded)));
    assert!(matches!(record_merged_as(&linked.airc, &merged(&stale)).await, Err(MergeUnrecorded::Superseded { .. })), "a stale approval is refused, never told already recorded");
}
