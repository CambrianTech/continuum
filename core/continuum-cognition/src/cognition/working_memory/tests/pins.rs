#![cfg(test)]
use super::*;

// what this catches (card c8303c32, Kimi 2026-09-21; Astra's block on #4315): a checkpoint
// that rooted her at a card is restored and the board no longer counts the card as hers.
// The wake carries the believed card as a question until a board ANSWERS (an unseen card
// keeps it open, and a checkpoint carries it), and the notice says what the board said — held by a peer, lapsed and open,
// moved on to Review/Merged/Closed, or UNKNOWN because no board she stands in shows it —
// never "nobody holds it" from missing visibility, never "X took it" for an expired
// owner field that is merely history. Two work turns, then gone.
#[test]
fn a_claim_gone_while_she_slept_is_said_from_the_boards_verdict_and_unknown_is_not_vacant() {
    let believed = uuid::Uuid::new_v4();
    let wm = WorkingMemory::new(3);
    let mut snap = wm.snapshot();
    snap.acting_card = Some(believed);
    let woke = WorkingMemory::new(3);
    woke.restore(snap);
    assert_eq!((woke.claim_to_ask(), woke.unanswered_claim()), (Some(believed), Some(believed)), "the belief is a question until a board answers");
    assert_eq!(woke.board_answered(uuid::Uuid::new_v4(), BoardSays::Hers), ClaimSaid::Nothing, "an answer about another card settles nothing");
    assert_eq!(woke.claim_to_ask(), Some(believed));

    let peer = uuid::Uuid::new_v4();
    let facts = |wm: &WorkingMemory| wm.pinned_facts().join("\n");

    assert_eq!(woke.board_answered(believed, BoardSays::Unseen), ClaimSaid::Told(ClaimGone::Unknown));
    let f = facts(&woke);
    assert!(f.contains("no board you stand in shows it") && f.contains("before assuming"), "{f}");
    assert!(!f.contains("nobody holds it") && !f.contains("took it"), "unknown is not vacant and names no thief: {f}");

    assert_eq!(woke.unanswered_claim(), Some(believed), "unseen is not an answer: the question is carried");

    assert_eq!(woke.board_answered(believed, BoardSays::Gone(ClaimGone::HeldBy { peer, expires_at_ms: Some(1_790_000_000_000) })), ClaimSaid::Told(ClaimGone::HeldBy { peer, expires_at_ms: Some(1_790_000_000_000) }));
    let f = facts(&woke);
    assert!(f.contains("NO LONGER YOURS") && f.contains(&peer.simple().to_string()[..8]) && f.contains("lease edge"), "{f}");
    assert!(f.contains("board now shows") && !f.contains("took it") && !f.contains("lapsed"), "observed state, not a story: {f}");
    assert!(f.contains("only when it reads claimable") && f.contains("untouched"), "{f}");

    assert_eq!(woke.board_answered(believed, BoardSays::Gone(ClaimGone::Lapsed { expired_at_ms: None })), ClaimSaid::Told(ClaimGone::Lapsed { expired_at_ms: None }));
    let f = facts(&woke);
    assert!(f.contains("nobody holds it") && f.contains(&format!("work/claim {believed}")), "{f}");
    assert!(!f.contains("lease edge"), "no edge invented: {f}");

    assert_eq!(woke.board_answered(believed, BoardSays::Gone(ClaimGone::LapsedHers { expired_at_ms: Some(1_790_000_000_000), state: "review" })), ClaimSaid::Told(ClaimGone::LapsedHers { expired_at_ms: Some(1_790_000_000_000), state: "review" }));
    let f = facts(&woke);
    assert!(!f.contains("NO LONGER YOURS") && !f.contains("nobody") && !f.contains("takes it back"), "her own lapsed claim is not a lost card, and nothing is said of who came since: {f}");
    assert!(f.contains("At the last read") && f.contains("if that is unchanged") && f.contains(&format!("work/claim {believed} renews it")), "eligible when read, never a promise: {f}");
    assert!(f.contains("card in review") && f.contains("lease edge") && f.contains("untouched"), "{f}");

    assert_eq!(woke.board_answered(believed, BoardSays::Gone(ClaimGone::MovedOn { state: "review" })), ClaimSaid::Told(ClaimGone::MovedOn { state: "review" }));
    let f = facts(&woke);
    assert!(f.contains("shows it in review") && f.contains("not a lapse") && !f.contains("work/claim"), "{f}");

    assert_eq!(woke.unanswered_claim(), None, "an answered belief is on the board, not in the checkpoint");
    assert_eq!(woke.board_answered(believed, BoardSays::Unseen), ClaimSaid::Nothing, "a board gone dark after an answer leaves the answer standing");
    assert!(facts(&woke).contains("shows it in review"));

    // Two work turns, then gone — the wake's turn and the one that decides the pull; the question ends with it.
    woke.end_of_turn();
    assert!(facts(&woke).contains("[claim]"), "still there for the pull decision");
    assert_eq!(woke.claim_to_ask(), Some(believed), "and still asked while it stands");
    woke.end_of_turn();
    assert!(!facts(&woke).contains("[claim]"), "and not a standing condition");
    assert_eq!(woke.claim_to_ask(), None);
    assert_eq!(woke.board_answered(believed, BoardSays::Gone(ClaimGone::Unknown)), ClaimSaid::Nothing, "a settled belief is not reopened by a late answer");

    // A snapshot rooted nowhere has nothing to compare.
    let home = WorkingMemory::new(3);
    home.restore(WorkingMemory::new(3).snapshot());
    assert_eq!((home.claim_to_ask(), home.unanswered_claim()), (None, None));
}

// what this catches (Sahar, card 5bd642f7, 2026-12-23; Codex on #6527): a notice pinned at the wake outliving
// the fact it reported. She was told her lease had lapsed; the board then showed the claim renewed, or a peer
// holding the card, and the old sentence stayed in her window for its two turns. A later answer replaces the
// notice, a renewal takes it down, and an unchanged answer does not extend it.
#[test]
fn a_later_board_answer_replaces_or_withdraws_the_claim_notice() {
    let (believed, peer) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
    let facts = |wm: &WorkingMemory| wm.pinned_facts().join("\n");
    let woken = || {
        let mut snap = WorkingMemory::new(3).snapshot();
        snap.acting_card = Some(believed);
        let wm = WorkingMemory::new(3);
        wm.restore(snap);
        wm
    };
    let lapsed = ClaimGone::LapsedHers { expired_at_ms: Some(1_790_000_000_000), state: "claimed" };

    // A peer claimed it between the wake's read and her next turn: the eligible-to-renew notice is gone.
    let wm = woken();
    assert_eq!(wm.board_answered(believed, BoardSays::Gone(lapsed)), ClaimSaid::Told(lapsed));
    wm.end_of_turn();
    let taken = ClaimGone::HeldBy { peer, expires_at_ms: Some(1_790_000_600_000) };
    assert_eq!(wm.board_answered(believed, BoardSays::Gone(taken)), ClaimSaid::Told(taken));
    let f = facts(&wm);
    assert!(f.contains("NO LONGER YOURS") && !f.contains("renews it") && f.matches("[claim]").count() == 1, "one notice, the newer one: {f}");
    wm.end_of_turn();
    assert!(facts(&wm).contains("[claim]"), "news gets its own two turns");

    // Her claim renewed: nothing is left to say, and nothing left to ask.
    let wm = woken();
    wm.board_answered(believed, BoardSays::Gone(lapsed));
    assert_eq!(wm.board_answered(believed, BoardSays::Hers), ClaimSaid::Withdrawn);
    assert!(!facts(&wm).contains("[claim]"));
    assert_eq!(wm.claim_to_ask(), None);

    // The same answer again is not news: it neither re-pins nor outlives its two turns.
    let wm = woken();
    wm.board_answered(believed, BoardSays::Gone(lapsed));
    wm.end_of_turn();
    assert_eq!(wm.board_answered(believed, BoardSays::Gone(lapsed)), ClaimSaid::Nothing);
    wm.end_of_turn();
    assert!(!facts(&wm).contains("[claim]"));

    // Unseen is said once: a second unseen read neither re-pins nor extends it, the notice ends after its
    // two turns, and the question stays open and in the checkpoint (Codex on #6528 b7cc8a59: it was re-pinned
    // every turn and stood indefinitely).
    let wm = woken();
    assert_eq!(wm.board_answered(believed, BoardSays::Unseen), ClaimSaid::Told(ClaimGone::Unknown));
    wm.end_of_turn();
    assert_eq!(wm.board_answered(believed, BoardSays::Unseen), ClaimSaid::Nothing);
    wm.end_of_turn();
    assert!(!facts(&wm).contains("[claim]"), "said once, for two turns");
    assert_eq!((wm.claim_to_ask(), wm.unanswered_claim()), (Some(believed), Some(believed)), "the question outlives its notice");
    assert_eq!(wm.board_answered(believed, BoardSays::Hers), ClaimSaid::Nothing, "nothing stands, so nothing is withdrawn");
    assert_eq!((wm.claim_to_ask(), wm.unanswered_claim()), (None, None));

    // Unseen, then the board shows it hers while the unknown notice still stands: the notice comes down
    // (same finding: the belief settled and left "[claim] ... nothing can be said" in her window).
    let wm = woken();
    wm.board_answered(believed, BoardSays::Unseen);
    assert_eq!(wm.board_answered(believed, BoardSays::Hers), ClaimSaid::Withdrawn);
    assert_eq!((facts(&wm).contains("[claim]"), wm.claim_to_ask(), wm.unanswered_claim()), (false, None, None));

    // The board agreeing at the wake says nothing at all.
    let wm = woken();
    assert_eq!(wm.board_answered(believed, BoardSays::Hers), ClaimSaid::Nothing);
    assert_eq!((wm.claim_to_ask(), facts(&wm).contains("[claim]")), (None, false));
}

// what this catches: a rooting fact aging out of the three-deep window mid-turn.
// Pinned facts survive any number of recorded entries, are replaced by key (a
// re-root overwrites, never duplicates), and leave when unpinned — while the
// FIFO keeps aging out as before.
#[test]
fn a_pinned_fact_survives_the_window_and_is_replaced_by_key() {
    let wm = WorkingMemory::new(3);
    wm.pin_fact("hands", "[hands] rooted at /a");
    wm.pin_fact("env", "[env] python at /a/env/bin/python");
    for i in 0..12 {
        wm.record_fact(&format!("chatty fact {i}"));
    }
    assert_eq!(
        wm.entries.lock().len(),
        3,
        "the FIFO still ages out at capacity"
    );
    assert_eq!(
        wm.pinned_facts(),
        vec![
            "[hands] rooted at /a".to_string(),
            "[env] python at /a/env/bin/python".to_string()
        ]
    );
    wm.pin_fact("hands", "[hands] rooted at /b");
    assert_eq!(
        wm.pinned_facts()[0],
        "[hands] rooted at /b",
        "replaced by key, never duplicated"
    );
    assert_eq!(wm.pinned_facts().len(), 2);
    wm.unpin_fact("hands");
    wm.unpin_fact("env");
    assert!(wm.pinned_facts().is_empty());
    // The input projection uses the same scope predicate as the memory trail.
    wm.set_scope(Some("/a".into()));
    {
        let mut entries = wm.entries.lock();
        entries[0].scope = Some("/a".into());
        entries[1].scope = Some("/b".into());
    }
    assert_eq!(wm.notices(), vec!["chatty fact 9", "chatty fact 11"]);
    wm.set_scope(Some("/b".into()));
    assert_eq!(wm.notices(), vec!["chatty fact 10", "chatty fact 11"]);
    // Turn lifetimes: a 1-turn pin dies at the first turn end, a 2-turn pin at the second.
    wm.pin_fact("hands", "[hands] rooted at /c");
    wm.pin_fact_for_turns("released", "[released] card x", 2);
    wm.end_of_turn();
    assert_eq!(
        wm.pinned_facts(),
        vec!["[released] card x".to_string()],
        "the release reaches the next turn"
    );
    wm.end_of_turn();
    assert!(wm.pinned_facts().is_empty(), "and leaves after it");
    assert!(!wm.notices().iter().any(|text| text.contains("[released]")));
}

// what this catches: a count that moves every act sitting ahead of notices that hold. Her
// [investigation] distribution changed on every act and stood before her workspace notice, so an
// epoch start's reuse ended there (Aris on the M5, 2026-11-06 19:05Z). A tally lists last, after
// every pin and fact, wherever it was pinned.
#[test]
fn a_tally_lists_after_every_notice_that_holds() {
    let wm = WorkingMemory::new(3);
    wm.pin_tally("recent-action-distribution", "[investigation] code/read ×3");
    wm.pin_fact("hands", "[hands] rooted at /c");
    wm.record_fact("a fact");
    assert_eq!(wm.notices(), vec!["[hands] rooted at /c", "a fact", "[investigation] code/read ×3"]);
}
