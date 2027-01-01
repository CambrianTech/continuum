#![cfg(test)]
use super::*;
use airc_core::PeerId;

fn card(state: airc_work::model::CardState, reviews: bool) -> airc_lib::WorkCard {
    airc_lib::WorkCard {
        card_id: airc_lib::WorkCardId::from_uuid(Uuid::from_u128(7)),
        repo: airc_work::RepoId::new("acme/repo").expect("repo id"),
        title: "fix the thing".into(),
        body: None,
        priority: airc_work::model::Priority::P1,
        lane_id: None,
        state,
        owner: Some(PeerId::from_u128(1)),
        claim_id: Some(airc_work::ClaimId::from_uuid(Uuid::from_u128(9))),
        claim_provenance: None,
        claim_expires_at_ms: Some(2_000),
        last_heartbeat_at_ms: Some(1_000),
        pull_request: None,
        created_by: PeerId::from_u128(1),
        created_at_ms: 0,
        updated_at_ms: 0,
        reviews: reviews.then(|| airc_lib::WorkCardId::from_uuid(Uuid::from_u128(8))),
        submissions: vec![],
        last_submission_rejection: None,
    }
}

fn ledger(at_ms: u64) -> CardLedger {
    CardLedger {
        card_id: Uuid::from_u128(7),
        known: vec![],
        hypotheses: vec![],
        unknown: String::new(),
        next_test: "run the failing test".into(),
        decided_fix: None,
        at_ms,
        by: Uuid::from_u128(1),
    }
}

// what this catches (the M5 2026-12-06 21:50Z: Aris re-posted the same ledgers for three cards every ~9 s): a
// note saying what her last note on the card said published again, a changed note refused, or one card's note
// standing in for another's in a cycle across cards.
#[test]
fn a_note_saying_the_same_about_a_card_is_known_and_a_changed_one_is_not() {
    let me = Uuid::from_u128(102);
    let other_card = CardLedger { card_id: Uuid::from_u128(8), ..ledger(1_500) };
    assert_eq!(noted_already(me, &ledger(1_000)), None, "nothing noted yet");
    note_ledger(me, &ledger(1_000));
    note_ledger(me, &other_card);
    assert_eq!(noted_already(me, &ledger(9_000)), Some(1_000), "the same thought, later, across a cycle of cards");
    let changed = CardLedger { next_test: "read the review".into(), ..ledger(9_000) };
    assert_eq!(noted_already(me, &changed), None, "a new next test is new");
}

// what this catches: the record carries the WHOLE card and ledger the turn stamped (never a
// subset), flags a ledger that acts postdate, and is None for a citizen at home with nothing.
#[test]
fn the_seam_composes_whole_structs_from_what_the_turn_stamped() {
    let me = Uuid::from_u128(101);
    assert!(compose(me, TornBy::Stop, None, None, 5_000).is_none());
    note_held(
        me,
        None,
        &card(airc_work::model::CardState::InProgress, false),
        2_500,
    );
    note_ledger(me, &ledger(3_000));
    let fresh = compose(me, TornBy::Stop, None, None, 5_000).expect("held work hands off");
    assert_eq!(
        fresh.card.as_ref().map(|c| c.claim_expires_at_ms),
        Some(Some(2_000))
    );
    assert_eq!(
        fresh.ledger.as_ref().map(|l| l.next_test.as_str()),
        Some("run the failing test")
    );
    assert!(
        !fresh.acts_after_ledger,
        "the note at 3000 was written after the rooting at 2500"
    );
    note_held(
        me,
        None,
        &card(airc_work::model::CardState::InProgress, false),
        4_000,
    );
    let stale = compose(me, TornBy::Stop, None, None, 5_000).expect("held");
    assert!(
        stale.acts_after_ledger,
        "a work turn rooted at 4000 postdates the note at 3000"
    );
}

// what this catches: the seam walk partitions whole cards — a live-held work card is
// `card`, a review card she holds and her card in Review are obligations, never dropped.
#[test]
fn owned_cards_partition_into_the_held_card_and_obligations() {
    let me = Uuid::from_u128(102);
    let room = airc_lib::Room {
        version: 1,
        name: "r".into(),
        wire: std::path::PathBuf::new(),
        channel: airc_core::RoomId::from_uuid(Uuid::from_u128(55)),
        joined_at_ms: 0,
    };
    // Three DISTINCT cards: the record dedups obligations by card id.
    let mut in_progress = card(airc_work::model::CardState::InProgress, false);
    in_progress.card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(71));
    let mut in_review = card(airc_work::model::CardState::Review, false);
    in_review.card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(72));
    let mut review_held = card(airc_work::model::CardState::Claimed, true);
    review_held.card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(73));
    let owned = vec![
        (room.clone(), in_review),
        (room.clone(), review_held),
        (room.clone(), in_progress.clone()),
    ];
    note_held(me, None, &in_progress, 1_400);
    note_owned(me, &owned, &[], 1_500);
    let h = compose(me, TornBy::Periodic, None, None, 9_000).expect("held");
    assert_eq!(h.room, Some(Uuid::from_u128(55)));
    assert_eq!(
        h.card.map(|c| c.state),
        Some(airc_work::model::CardState::InProgress)
    );
    assert_eq!(h.obligations.len(), 2);
}

// what this catches (81097858): an older held card/ledger replacing the card whose
// checkout was bound, and a renewed claim masquerading as the previous hands.
#[test]
fn renewal_refreshes_bound_claim_without_selecting_another_task() {
    let me = Uuid::from_u128(110);
    let room = airc_lib::Room {
        version: 1,
        name: "r".into(),
        wire: std::path::PathBuf::new(),
        channel: airc_core::RoomId::from_uuid(Uuid::from_u128(56)),
        joined_at_ms: 0,
    };
    let older = card(airc_work::model::CardState::Review, false);
    let mut current = card(airc_work::model::CardState::InProgress, false);
    current.card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(74));
    note_ledger(me, &ledger(1_000));
    note_held(me, None, &current, 1_200);
    current.claim_expires_at_ms = Some(3_000);
    let mut owned = vec![(room.clone(), older), (room, current.clone())];
    note_owned(me, &owned, &[], 1_500);
    let root = std::path::Path::new("current-checkout");
    let h = compose(me, TornBy::Periodic, Some(root), None, 1_600).expect("bound");
    assert_eq!(h.card, Some(current.clone()));
    assert_eq!(
        h.ledger,
        Some(ledger(1_000)),
        "retain the note with its own identity"
    );
    assert!(render_on_wake(&h, "abc", 1_600).contains("(not the bound card)"));
    owned[1].1.claim_id = Some(airc_work::ClaimId::from_uuid(Uuid::from_u128(100)));
    note_owned(me, &owned, &[], 1_700);
    let h = compose(me, TornBy::Periodic, Some(root), None, 1_800).expect("staged");
    assert!(
        h.card.is_none(),
        "a different claim has not bound these hands"
    );
    assert!(
        h.staged.is_some(),
        "retain the checkout evidence without inventing a task"
    );
    // A failed card bind leaving this intact is persona's to test (card_hands moved up):
    // `a_failed_bind_keeps_the_bound_card_in_the_handoff`.
    note_held(me, None, &current, 1_850);
    assert_eq!(
        compose(me, TornBy::Periodic, Some(root), None, 1_875)
            .expect("bound")
            .card,
        Some(current)
    );
    note_unbound(me);
    assert!(compose(me, TornBy::Periodic, None, None, 1_900)
        .expect("ledger retained")
        .card
        .is_none());
}

// what this catches (Cormac on #4407): a card she no longer holds must not ride into the
// next life. After a rooting stamped it, a seam walk that shows no hold CLEARS it, and
// the wake line says she held no card instead of naming finished work.
#[test]
fn a_walk_with_no_hold_clears_the_card_she_once_rooted_at() {
    let me = Uuid::from_u128(104);
    note_held(
        me,
        None,
        &card(airc_work::model::CardState::InProgress, false),
        1_000,
    );
    assert!(compose(me, TornBy::Stop, None, None, 2_000)
        .expect("held")
        .card
        .is_some());
    note_owned(me, &[], &[], 2_000);
    note_ledger(me, &ledger(1_500));
    let h = compose(me, TornBy::Stop, None, None, 3_000).expect("a ledger still hands off");
    assert!(h.card.is_none(), "the walk is the freshest truth");
    assert!(!h.acts_after_ledger, "no rooting survives the clear");
    let line = render_on_wake(&h, "abc", 3_000);
    assert!(line.contains("You held no card at the seam"), "{line}");
}

// what this catches (Cormac on #4407): a deploy claim abandoned by a reboot that died
// must read as a plain STOP at the seam, not as "a deploy did NOT land"; a claim whose
// owner is alive is a Deploy, whole; a periodic write is Periodic whatever the file says.
#[test]
fn a_dead_owners_claim_is_a_stop_and_a_live_owners_claim_is_a_deploy() {
    let root = std::env::temp_dir().join(format!("handoff-claim-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&root).expect("temp root");
    let now_ms = 10_000_000;
    let dead = DeployClaim {
        pid: 2_147_483_000, // no such process
        started_ms: now_ms - 1_000,
        target_sha: "deadbeef00".into(),
        renewed_ms: 0,
        progress_ms: 0,
    };
    continuum_cli_lifecycle::deploy_claim::write(&root, &dead).expect("claim written");
    assert_eq!(
        torn_by_for(SaveReason::Seam, Some(&root), now_ms),
        TornBy::Stop
    );
    assert_eq!(
        torn_by_for(SaveReason::Periodic, Some(&root), now_ms),
        TornBy::Periodic
    );
    let live = DeployClaim {
        pid: std::process::id() as i32,
        started_ms: now_ms - 1_000,
        target_sha: "cafef00d00".into(),
        renewed_ms: 0,
        progress_ms: 0,
    };
    continuum_cli_lifecycle::deploy_claim::write(&root, &live).expect("claim written");
    assert_eq!(
        torn_by_for(SaveReason::Seam, Some(&root), now_ms),
        TornBy::Deploy(live)
    );
    assert_eq!(torn_by_for(SaveReason::Seam, None, now_ms), TornBy::Stop);
    let _ = std::fs::remove_dir_all(&root);
}

// what this catches (Kimi's #1, the Aris shape: live work reading as lapsed): the record
// carries her claim id and lease edge — on the WHOLE card, never re-picked — and the
// wake line names both and says holding is UNVERIFIED until the board answers.
#[test]
fn the_wake_line_names_the_claim_and_its_lease_edge_and_calls_holding_unverified() {
    let me = Uuid::from_u128(105);
    note_held(
        me,
        None,
        &card(airc_work::model::CardState::InProgress, false),
        1_000,
    );
    let h = compose(me, TornBy::Stop, None, None, 2_000).expect("held");
    let held = h.card.as_ref().expect("the whole card rides in the record");
    assert_eq!(held.claim_id.map(|c| c.as_uuid()), Some(Uuid::from_u128(9)));
    assert_eq!(held.claim_expires_at_ms, Some(2_000));
    let line = render_on_wake(&h, "abc", 2_000);
    assert!(line.contains("claim 00000000"), "{line}");
    // The lease edge reads as time relative to now, never raw Unix ms (card 5d447195).
    assert!(
        line.contains("lapsed under a minute ago (at 1970-01-01 00:00Z)"),
        "{line}"
    );
    assert!(!line.contains("Unix ms"), "{line}");
    // what this catches: a held claim shown as a countdown she heartbeats against, when it
    // renews itself while she works (Atlas, 17 work/heartbeat calls, the M5 2026-12-01).
    let mut held_now = h.clone();
    if let Some(card) = held_now.card.as_mut() {
        card.claim_expires_at_ms = Some(2_000 + 5 * 60_000);
    }
    let line = render_on_wake(&held_now, "abc", 2_000);
    assert!(line.contains("renews itself while you work") && !line.contains("min left"), "{line}");
    assert_eq!(
        super::ago_phrase(0, 3 * 60 * 60_000),
        "~3 h ago (at 1970-01-01 00:00Z)"
    );
    assert!(
        line.contains("holding is UNVERIFIED until the board answers"),
        "{line}"
    );
    // Regression f428279d: Kimi woke with the oldest candidate called "latest".
    // AIRC orders by accepted transcript events, not publisher clocks. Exercise the
    // same selector used by review consumers with the newer event's clock behind.
    assert!(
        !line.contains("Latest submission on it"),
        "an empty card invents no candidate"
    );
    let mut h = h;
    let held = h.card.as_mut().expect("held card");
    let newer = airc_work::WorkSubmission {
        submission_id: airc_work::SubmissionId::from_uuid(Uuid::from_u128(201)),
        card_id: held.card_id,
        claim_id: held.claim_id.expect("claim"),
        instance: "card".into(),
        base_sha: airc_work::GitObjectId::new("a".repeat(40)).expect("base"),
        head: airc_work::SubmissionHead::Unrecorded,
        artifact: airc_blobs::MediaRef {
            hash: airc_blobs::ContentHash::from_bytes(b"corrected patch"),
            size_bytes: 15,
            mime: Some("text/x-patch".into()),
        },
        publisher: held.owner.expect("owner"),
        submitted_at_ms: 1_000,
    };
    let mut older = newer.clone();
    older.submission_id = airc_work::SubmissionId::from_uuid(Uuid::from_u128(202));
    older.submitted_at_ms = 1_500;
    held.submissions = vec![newer.clone(), older.clone()];
    let line = render_on_wake(&h, "abc", 2_000);
    assert!(
        line.contains(&format!(
            "Latest submission on it: {},",
            newer.submission_id
        )),
        "{line}"
    );
    assert!(
        !line.contains(&older.submission_id.to_string()),
        "the obsolete candidate must not be named latest: {line}"
    );
}

// what this catches (Kimi's #3 and #5): a deploy that did not land is SAID, a landed one
// is said, the age is rendered, and the render ends by mandating the board diff.
#[test]
fn the_wake_line_says_whether_the_deploy_landed_and_mandates_a_board_read() {
    let claim = DeployClaim {
        pid: 1,
        started_ms: 0,
        target_sha: "abcdef123456789".into(),
        renewed_ms: 0,
        progress_ms: 0,
    };
    let h = Handoff {
        written_ms: 60_000,
        build_sha: "old".into(),
        torn_by: TornBy::Deploy(claim),
        room: None,
        card: None,
        ledger: None,
        acts_after_ledger: false,
        staged: None,
        obligations: vec![],
        settled_obligations: vec![],
    };
    let landed = render_on_wake(&h, "abcdef123", 60_000 + 5 * 60_000);
    assert!(landed.contains("LANDED"), "{landed}");
    assert!(landed.contains("~5 min ago"), "{landed}");
    assert!(
        landed.ends_with("the board moved while you were dark."),
        "{landed}"
    );
    let missed = render_on_wake(&h, "fffff0000", 60_000);
    assert!(missed.contains("did NOT land"), "{missed}");
    assert!(missed.contains("running fffff0000"), "{missed}");
}

// what this catches: a root that is not a git tree renders as UNMEASURED with its reason,
// never as a clean tree.
#[test]
fn a_root_that_cannot_be_read_is_unmeasured_not_clean() {
    let dir = std::env::temp_dir().join(format!("handoff-not-git-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let staged = staged_state(&dir, std::time::Instant::now() + STAGED_READ_BOUND);
    assert!(matches!(staged, Staged::Unmeasured { .. }), "{staged:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

// what this catches (card ded4bd84, M5 2026-12-28): a filed verdict never changes the review card —
// WorkSubmissionReviewed only joins the projection's own review list and the card stays open until its PR
// merges — so partitioning obligations from open state alone said "you owe a review" forever after her own
// verdict was filed (verdict 12:04Z, seam handoffs at 12:42Z/13:16Z still owed). A held review card with a
// landed verdict settles as decided, never owed; without one it stays owed. Her own card in Review behaves
// the same against a verdict on its LATEST submission.
#[test]
fn a_filed_verdict_moves_the_obligation_out_of_owed() {
    let me = Uuid::from_u128(107);
    let room = airc_lib::Room {
        version: 1,
        name: "r".into(),
        wire: std::path::PathBuf::new(),
        channel: airc_core::RoomId::from_uuid(Uuid::from_u128(57)),
        joined_at_ms: 0,
    };
    let mut review_held = card(airc_work::model::CardState::Claimed, true);
    review_held.card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(81));
    review_held.claim_expires_at_ms = Some(10_000); // held across both walks below
    let parent = Uuid::from_u128(80);
    review_held.reviews = Some(airc_lib::WorkCardId::from_uuid(parent));
    let owned = vec![(room.clone(), review_held.clone())];

    // No verdict yet: owed, exactly as before.
    note_owned(me, &owned, &[], 1_000);
    let h = compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 2_000).expect("held");
    assert_eq!(h.obligations.len(), 1, "without a verdict the review is owed");
    assert!(render_on_wake(&h, "abc", 2_000).contains("you owe a review on"));

    // Her verdict filed at 1_500: the card itself is UNCHANGED (a verdict never edits one), but the
    // projection carries it — the obligation settles and renders as decided, never owed.
    let verdict = airc_work::WorkSubmissionReview {
        review_id: airc_work::WorkReviewId::from_uuid(Uuid::from_u128(91)),
        card_id: airc_lib::WorkCardId::from_uuid(parent),
        submission_id: airc_work::SubmissionId::from_uuid(Uuid::from_u128(90)),
        artifact: airc_blobs::MediaRef {
            hash: airc_blobs::ContentHash::from_bytes(b"verdict"),
            size_bytes: 7,
            mime: Some("text/x-patch".into()),
        },
        review_card_id: airc_lib::WorkCardId::from_uuid(Uuid::from_u128(81)),
        review_claim_id: airc_work::ClaimId::from_uuid(Uuid::from_u128(9)),
        reviewer: PeerId::from_u128(107),
        outcome: airc_work::WorkReviewOutcome::Passed,
        evidence: airc_blobs::MediaRef {
            hash: airc_blobs::ContentHash::from_bytes(b"evidence"),
            size_bytes: 8,
            mime: Some("text/x-patch".into()),
        },
        evidence_text: None,
        reviewed_at_ms: 1_500,
    };
    note_owned(me, &owned, &[verdict.clone()], 2_500);
    let h = compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 3_000).expect("held");
    assert!(h.obligations.is_empty(), "a filed verdict leaves nothing owed: {:?}", h.obligations);
    assert_eq!(h.settled_obligations.len(), 1);
    let line = render_on_wake(&h, "abc", 3_000);
    assert!(!line.contains("you owe a review on"), "{line}");
    assert!(line.contains("Passed") && line.contains("waits on merge or closure at most"), "{line}");

    // Fable's point on 59cd70ed: a verdict naming the WORK card but a DIFFERENT review card (an
    // older submission's) never settles THIS review card — only review_card_id is the rule.
    let mut foreign = verdict.clone();
    foreign.review_id = airc_work::WorkReviewId::from_uuid(Uuid::from_u128(95));
    foreign.review_card_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(70)); // an OLDER submission's review card
    note_owned(me, &owned, &[foreign], 2_600);
    let h = compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 2_700).expect("held");
    assert_eq!(h.obligations.len(), 1, "a verdict on the work card but another review card leaves THIS review owed: {:?}", h.obligations);
    assert!(!render_on_wake(&h, "abc", 2_700).contains("you owe nothing more"));

    // The symmetric direction: her own card in Review with a verdict on its LATEST submission is
    // settled too, not "awaiting a verdict"; a verdict on an older submission never settles it.
    let authored_id = airc_lib::WorkCardId::from_uuid(Uuid::from_u128(82));
    let mut authored = card(airc_work::model::CardState::Review, false);
    authored.card_id = authored_id;
    authored.submissions = vec![airc_work::WorkSubmission {
        submission_id: airc_work::SubmissionId::from_uuid(Uuid::from_u128(90)),
        card_id: authored_id,
        claim_id: authored.claim_id.expect("the fixture card is claimed"),
        instance: "card".into(),
        base_sha: airc_work::GitObjectId::new("a".repeat(40)).expect("base"),
        head: airc_work::SubmissionHead::Unrecorded,
        artifact: airc_blobs::MediaRef {
            hash: airc_blobs::ContentHash::from_bytes(b"patch"),
            size_bytes: 5,
            mime: Some("text/x-patch".into()),
        },
        publisher: authored.owner.expect("owner"),
        submitted_at_ms: 800,
    }];
    let owned = vec![(room.clone(), authored.clone())];
    note_owned(me, &owned, &[], 3_500);
    assert_eq!(compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 4_000).expect("the walk rooted her").obligations.len(), 1);
    let mut stale = verdict.clone();
    stale.review_id = airc_work::WorkReviewId::from_uuid(Uuid::from_u128(92));
    stale.submission_id = airc_work::SubmissionId::from_uuid(Uuid::from_u128(89)); // an OLDER submission
    stale.card_id = authored_id;
    note_owned(me, &owned, &[stale], 4_500);
    assert_eq!(
        compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 5_000).expect("rooted").obligations.len(),
        1,
        "a verdict on a superseded submission never settles the card as it stands"
    );
    let mut fresh = verdict.clone();
    fresh.review_id = airc_work::WorkReviewId::from_uuid(Uuid::from_u128(93));
    fresh.submission_id = airc_work::SubmissionId::from_uuid(Uuid::from_u128(90)); // the LATEST one
    fresh.card_id = authored_id;
    note_owned(me, &owned, &[fresh.clone()], 5_500);
    let h = compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 6_000).expect("rooted");
    assert!(h.obligations.is_empty(), "a verdict on the latest submission settles it: {:?}", h.obligations);
    assert_eq!(h.settled_obligations.len(), 1);

    // Fable's first point on 04938ae4: a FAILED verdict on HER card is the one landed verdict that
    // still owes an act — rendered as the send-back it is, never under "nothing owed". (The review-card
    // half stays settled whatever its outcome: her filed verdict settles what she owed.)
    let mut sent_back = fresh;
    sent_back.review_id = airc_work::WorkReviewId::from_uuid(Uuid::from_u128(94));
    sent_back.outcome = airc_work::WorkReviewOutcome::Failed;
    note_owned(me, &owned, &[sent_back], 6_500);
    let h = compose(me, TornBy::Periodic, Some(std::path::Path::new("root")), None, 7_000).expect("rooted");
    assert!(h.obligations.is_empty(), "{:?}", h.obligations);
    let line = render_on_wake(&h, "abc", 7_000);
    assert!(!line.contains("you owe nothing more"), "{line}");
    assert!(line.contains("Failed") && line.contains("you owe the fix and a resubmission"), "{line}");
}
