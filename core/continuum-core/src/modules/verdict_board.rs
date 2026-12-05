//! THE BOARD FOLLOWS THE VERDICT — in both directions.
//!
//! One place, for every path that records a SWE verdict (a citizen's `PASS: done`, the
//! tick sweep, an operator `benchmark/swe-grade`): a RESOLVED instance closes its cards
//! and the room hears it; a FAILED instance goes BACK to its holder with the failing
//! tests named, and the card returns to in-progress so she works it again.
//!
//! Why the second half exists: django-11749 (2026-09-07) was graded `resolved=false`
//! with `failed_tests = [test_mutually_exclusive_group_required_options]` at 17:13Z;
//! the verdict reached her experience stream and nothing else. No room line, no card
//! change — she spent the next two hours re-running a repro that "looks good", blind to
//! the one test the grader had already named. A grade is feedback; feedback that never
//! reaches the hands that can act on it is a number in a file.
//!
//! An UNGRADEABLE result writes no verdict and touches nothing here (probe
//! `benchmark.verdict.board_close_skipped` says so at the call site).

use std::sync::Arc;

use uuid::Uuid;

use crate::cognition::swe_bench::SweVerdict;

/// What happened to the board card — the line must say it, never assume it (Astra's
/// review of #3868: a failed board write must not produce a success claim in the room).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoardMove {
    /// Another round graded this instance; this card only hears of it.
    Informed,
    Closed,
    ReturnedToHolder,
    Failed(String),
}

/// The line the room hears. Pure so it is tested, not restated.
pub fn verdict_line(verdict: &SweVerdict, holder_name: Option<&str>, moved: &BoardMove) -> String {
    // A voided test is named, never silently dropped from the count: the reader sees what
    // the grader set aside and why, and can check it.
    let voided = if verdict.env_void_p2p.is_empty() {
        String::new()
    } else {
        format!(
            " ({} set aside as environment faults: they fail on the unpatched tree here too — {})",
            verdict.env_void_p2p.len(),
            verdict.env_void_p2p.join(", ")
        )
    };
    let score = format!(
        "FAIL_TO_PASS {}/{}, PASS_TO_PASS {}/{}{voided}",
        verdict.f2p_passed, verdict.f2p_total, verdict.p2p_passed, verdict.p2p_total
    );
    let card = match moved {
        BoardMove::Closed => "The card is closed.".to_string(),
        BoardMove::Informed => "This is another round's grade of the same instance; this card's state is unchanged.".to_string(),
        BoardMove::ReturnedToHolder => "The card is back with you as in-progress: make the \
             failing test pass in your checkout, then 'PASS: done' again."
            .to_string(),
        BoardMove::Failed(e) => format!(
            "The board card could NOT be moved ({e}); it reads as you left it — the grade \
             above still stands."
        ),
    };
    if verdict.resolved {
        return format!("✅ {} RESOLVED — {score}. {card}", verdict.instance_id);
    }
    let at = holder_name.map(|n| format!("@{n} ")).unwrap_or_default(); // unwrap_or: no live holder → an undirected room line, never a bare "@"
    let charged: Vec<&str> = verdict
        .failed_tests
        .iter()
        .filter(|t| !verdict.env_void_p2p.contains(t))
        .map(String::as_str)
        .collect();
    let failing = if charged.is_empty() {
        String::new()
    } else {
        format!(" — still failing: {}", charged.join(", "))
    };
    format!(
        "❌ {at}{} graded: not resolved — {score}{failing}. {card}",
        verdict.instance_id
    )
}

/// What a recorded verdict does to the board. Never called for gold or ungradeable runs.
/// How a verdict is followed onto the board.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowMode {
    /// The grade just landed: move the cards, tell every card's room (the holder hears it).
    Live,
    /// THE RECONCILER (card 52842311): a verdict already on file whose cards the board
    /// never settled — move what still needs moving, say it only when a card actually
    /// moved, never re-inform other rounds' cards pass after pass.
    Reconcile,
}

/// What one follow moved, for the pass receipt.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FollowTally {
    pub closed: u64,
    pub returned: u64,
    pub review_closed: u64,
    pub failed: u64,
}

pub async fn follow(verdict: &SweVerdict) {
    let _ = follow_with(verdict, FollowMode::Live).await;
}

/// THE VERDICT LAW, applied on the tick: every card the tracker still counts as
/// unsettled whose instance has a verdict on file is followed again — the parent
/// parked in REVIEW when the grade landed, the review card nobody pulled, the
/// duplicate in another round. Idempotent: a card the board already moved is not on
/// the list; one that cannot be moved is probed and retried next pass. Measured
/// 2026-09-14: django-12663 resolved 18 h earlier, its parent in review, the round
/// 7/8 forever.
pub async fn reconcile_verdicted() -> FollowTally {
    let pending = crate::cognition::bench_round::unsettled_cards_with(|instance| {
        crate::cognition::swe_bench::read_verdict(instance)
    });
    let mut seen: Vec<String> = Vec::new();
    let mut tally = FollowTally::default();
    for (_card, instance, verdict) in pending {
        if seen.contains(&instance) {
            continue;
        }
        seen.push(instance.clone());
        // A failed verdict returns the card to its holder ONCE, live; on the tick it
        // would hand it back every pass. Reconcile only what a resolve settles.
        if !verdict.resolved {
            continue;
        }
        let t = follow_with(&verdict, FollowMode::Reconcile).await;
        tally.closed += t.closed;
        tally.returned += t.returned;
        tally.review_closed += t.review_closed;
        tally.failed += t.failed;
    }
    if tally != FollowTally::default() {
        continuum_base::probe!(
            class = "benchmark.verdict.reconciled",
            closed = tally.closed,
            review_closed = tally.review_closed,
            returned = tally.returned,
            failed = tally.failed,
            instances = seen.len() as u64,
            "verdicts on file settled the cards the board had left open"
        );
    }
    tally
}

pub async fn follow_with(verdict: &SweVerdict, mode: FollowMode) -> FollowTally {
    let mut tally = FollowTally::default();
    let all = crate::cognition::bench_round::cards_for_instance(&verdict.instance_id);
    if all.is_empty() {
        return tally;
    }
    let short = |c: &Uuid| c.to_string().chars().take(8).collect::<String>();
    let Some(airc) = crate::persona::operator_peer::operator_airc() else {
        continuum_base::probe!(
            class = "benchmark.verdict.board_close_failed",
            instance = verdict.instance_id.as_str(),
            card = "-",
            error = "operator self-peer not online",
            "no airc handle to move the board card with"
        );
        return tally;
    };
    // THE CARD OWNS ITS GRADE (2026-09-13 00:14Z: one round's resolve closed two other rounds'
    // cards for the same instance — other holders' work — and could not even say so in their
    // rooms). The verdict MOVES the card the graded copy belongs to (the solver's live hold on
    // the board, or the only card when there is one) and only INFORMS the rest.
    // Each card's live owner and its open review card (airc's native `reviews` link), read
    // from one board snapshot.
    let (owners, open_reviews): (Vec<(Uuid, Option<Uuid>)>, Vec<(Uuid, Uuid)>) = match airc
        .work_board_complete(airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE)
        .await
    {
        Ok(board) => {
            let snap = board.snapshot();
            let owners = all
                .iter()
                .map(|c| {
                    let owner = snap
                        .cards
                        .iter()
                        .find(|k| k.card_id.as_uuid() == *c)
                        .and_then(|k| k.owner.map(|o| o.as_uuid()));
                    (*c, owner)
                })
                .collect();
            let open_reviews = snap
                .cards
                .iter()
                .filter(|k| !crate::cognition::card_facts::is_concluded(&k.state))
                .filter_map(|k| k.reviews.map(|parent| (parent.as_uuid(), k.card_id.as_uuid())))
                .filter(|(parent, _)| all.contains(parent))
                .collect();
            (owners, open_reviews)
        }
        Err(_) => (all.iter().map(|c| (*c, None)).collect(), Vec::new()),
    };
    let solver = Uuid::parse_str(&verdict.solver).ok();
    let (settle, inform) = cards_to_settle(&owners, solver, verdict.resolved);
    for card in inform {
        if mode == FollowMode::Reconcile {
            continue;
        }
        continuum_base::probe!(
            class = "benchmark.verdict.card_informed",
            instance = verdict.instance_id.as_str(),
            card = %short(&card),
            "another round's card for this instance — told of the grade, its state untouched"
        );
        say_in_card_room(verdict, card, &airc, &BoardMove::Informed).await;
    }
    for card in settle {
        // THE REVIEW PATH: a resolved parent whose gate opened a review card is closed
        // THROUGH the review card — the same transition a reviewer's pass makes
        // (`work::advance_card_state_effective`: the review card finishing settles the
        // review as passed and closes the parent). Closing the parent directly is
        // refused while its review is pending (measured 2026-09-14: 12663 sat in
        // review 18 h; the operator's close was a no-op; closing the review card
        // settled parent and round within a second).
        if verdict.resolved {
            if let Some(review) = open_reviews.iter().find(|(parent, _)| *parent == card).map(|(_, review)| *review) {
                match crate::persona::work_board::advance::advance_card_state(
                    &airc,
                    airc_lib::WorkCardId::from_uuid(review),
                    airc_lib::CardState::Closed,
                    crate::persona::work_board::advance::VIA_VERDICT,
                    None,
                )
                .await
                {
                    Ok(()) => {
                        tally.review_closed += 1;
                        tally.closed += 1;
                        continuum_base::probe!(
                            class = "benchmark.verdict.review_closed",
                            instance = verdict.instance_id.as_str(),
                            card = %short(&card),
                            review = %short(&review),
                            "the review card follows its resolved parent — closed as passed, parent closed through the gate"
                        );
                        say_in_card_room(verdict, card, &airc, &BoardMove::Closed).await;
                        continue;
                    }
                    Err(e) => continuum_base::probe!(
                        class = "benchmark.verdict.board_close_failed",
                        instance = verdict.instance_id.as_str(),
                        card = %short(&review),
                        error = %e,
                        "the review card could not be closed — falling through to the parent move; retried next pass"
                    ),
                }
            }
        }
        let card_id = airc_lib::WorkCardId::from_uuid(card);
        let next = if verdict.resolved {
            airc_lib::CardState::Closed
        } else {
            airc_lib::CardState::InProgress
        };
        let moved = match crate::persona::work_board::advance::advance_card_state(
            &airc,
            card_id,
            next,
            crate::persona::work_board::advance::VIA_VERDICT,
            None,
        )
        .await
        {
            Ok(()) if verdict.resolved => {
                continuum_base::probe!(
                    class = "benchmark.verdict.board_closed",
                    instance = verdict.instance_id.as_str(),
                    card = %short(&card),
                    resolved = verdict.resolved,
                    "the board card follows the verdict — closed"
                );
                BoardMove::Closed
            }
            Ok(()) => {
                continuum_base::probe!(
                    class = "benchmark.verdict.returned_to_holder",
                    instance = verdict.instance_id.as_str(),
                    card = %short(&card),
                    failing = %verdict.failed_tests.join(","),
                    "the board card follows the verdict — back to in-progress with the failing tests named"
                );
                BoardMove::ReturnedToHolder
            }
            Err(e) => {
                continuum_base::probe!(
                    class = "benchmark.verdict.board_close_failed",
                    instance = verdict.instance_id.as_str(),
                    card = %short(&card),
                    error = %e,
                    "the verdict is recorded but the board card could not be moved — it reads as she left it until the next pass"
                );
                BoardMove::Failed(e)
            }
        };
        match &moved {
            BoardMove::Closed => tally.closed += 1,
            BoardMove::ReturnedToHolder => tally.returned += 1,
            BoardMove::Failed(_) => tally.failed += 1,
            BoardMove::Informed => {}
        }
        let say = mode == FollowMode::Live || matches!(moved, BoardMove::Closed | BoardMove::ReturnedToHolder);
        if say {
            say_in_card_room(verdict, card, &airc, &moved).await;
        }
    }
    tally
}

/// The room hears the verdict, addressed to the holder. Authored by a live citizen who is
/// NOT the holder (a citizen's inbound stream skips her own lines, so a mention she
/// authored would be dropped), else by the operator.
async fn say_in_card_room(
    verdict: &SweVerdict,
    card: Uuid,
    operator: &Arc<airc_lib::Airc>,
    moved: &BoardMove,
) {
    let short = card.to_string().chars().take(8).collect::<String>();
    let Some(room) = crate::cognition::bench_round::room_for_card(card) else {
        continuum_base::probe!(
            class = "benchmark.verdict.line_not_posted",
            instance = verdict.instance_id.as_str(),
            card = %short,
            error = "no room for card",
            "the verdict has no room to be said in"
        );
        return;
    };
    let registry = crate::persona::PersonaAircRuntimeRegistry::try_global();
    // Three answers, kept apart (Astra's review): the board says WHO holds it, the board
    // says NOBODY holds it (a lapsed or unclaimed card), or the board could not be read
    // at all (then nobody is addressed, and the line says the holder is unknown).
    let (holder, historical) = match holder_of(card, room, registry.as_ref()).await {
        HolderRead::Held(h) => (Some(h), false),
        HolderRead::Unheld => (None, false),
        HolderRead::Unavailable(why) => {
            continuum_base::probe!(
                class = "benchmark.verdict.holder_unavailable",
                instance = verdict.instance_id.as_str(),
                card = %short,
                why = %why,
                "the live board could not be read — the verdict line addresses nobody"
            );
            (None, true)
        }
    };
    // A holder is a mesh citizen, not necessarily a runtime on this node.
    // Use the same durable identity lookup as the work board; presence and
    // local residency cannot decide whether a teammate is named in feedback.
    let holder_name = match holder {
        Some(id) => {
            let alias = match operator.peer_alias(airc_core::PeerId::from_uuid(id)).await {
                Ok(alias) => alias,
                Err(error) => {
                    continuum_base::probe!(
                        class = "benchmark.verdict.holder_name_unavailable",
                        instance = verdict.instance_id.as_str(),
                        card = %short,
                        holder = %id,
                        error = %error,
                        "identity lookup failed — the verdict still addresses the holder by id"
                    );
                    None
                }
            };
            Some(holder_label(id, alias.as_deref(), historical))
        }
        None => None,
    };
    let line = verdict_line(verdict, holder_name.as_deref(), moved);
    let voice: Arc<airc_lib::Airc> = registry
        .as_ref()
        .and_then(|r| r.any_live_citizen_other_than(holder))
        .map(|rt| rt.airc().clone())
        .unwrap_or_else(|| operator.clone()); // unwrap_or: no live citizen other than the holder → the operator speaks (never the holder herself)
    match crate::persona::airc_citizen::publish_text_in_room(&voice, room, &line).await {
        Ok(_) => continuum_base::probe!(
            class = "benchmark.verdict.line_posted",
            instance = verdict.instance_id.as_str(),
            card = %short,
            room = %room.to_string().chars().take(8).collect::<String>(),
            holder = %holder_name.unwrap_or_else(|| "-".into()), // unwrap_or: "-" = no live holder, a legible absence in the probe
            resolved = verdict.resolved,
            "the room heard the verdict"
        ),
        Err(e) => continuum_base::probe!(
            class = "benchmark.verdict.line_not_posted",
            instance = verdict.instance_id.as_str(),
            card = %short,
            error = %e,
            "the verdict is recorded but the room did not hear it"
        ),
    }
}

/// Keep an unnamed holder addressable and a historical guess visibly historical.
fn holder_label(id: Uuid, alias: Option<&str>, historical: bool) -> String {
    let name = alias
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| crate::cognition::card_holder::short8(&id)); // unwrap_or: unknown identity uses the board's addressable short id
    if historical {
        format!("{name} (dispatch assignee; live board unavailable)")
    } else {
        name
    }
}

/// What the live board says about the card's holder — three distinct answers.
#[derive(Debug, PartialEq, Eq)]
pub enum HolderRead {
    Held(Uuid),
    /// The board was read and no one holds the card (lapsed or unclaimed).
    Unheld,
    /// The board could not be read; the reason names the joint that failed.
    Unavailable(&'static str),
}

/// Who holds the card NOW, from the live board (`card.owner` alone is never cleared on
/// reopen, so the hold is decided by `card_holder::hold_of`). Read through any live
/// citizen's airc — citizens are seated in the run room; the operator may not be. A clock
/// that cannot be read is an unavailable read, never a made-up timestamp: zero would sort
/// before every lease expiry and call a lapsed hold live.
async fn holder_of(
    card: Uuid,
    room: Uuid,
    registry: Option<&crate::persona::PersonaAircRuntimeRegistry>,
) -> HolderRead {
    let Some(rt) = registry.and_then(|r| r.any_live_citizen()) else {
        return HolderRead::Unavailable("no live citizen to read the board through");
    };
    let airc = rt.airc().clone();
    let Ok(set) = airc.subscription_set().await else {
        return HolderRead::Unavailable("subscription set unreadable");
    };
    let Some(room) = set
        .all()
        .map(|sub| sub.as_room())
        .find(|r| r.channel.as_uuid() == room)
    else {
        return HolderRead::Unavailable("reading citizen is not subscribed to the card's room");
    };
    let Ok(board) = airc.work_board_in(&room).await else {
        return HolderRead::Unavailable("board read failed");
    };
    let board = board.snapshot();
    let Ok(now) = continuum_base::time::EpochMs::read() else {
        return HolderRead::Unavailable("clock before the epoch");
    };
    let now_ms = now.millis();
    let Some(found) = board.cards.iter().find(|c| c.card_id.as_uuid() == card) else {
        return HolderRead::Unavailable("card not on the board");
    };
    match crate::cognition::card_holder::hold_of(found, now_ms) {
        crate::cognition::card_holder::Hold::Held => match found.owner {
            Some(o) => HolderRead::Held(o.as_uuid()),
            None => HolderRead::Unheld,
        },
        crate::cognition::card_holder::Hold::Lapsed
        | crate::cognition::card_holder::Hold::Unclaimed => HolderRead::Unheld,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (2026-09-13): one round's resolve closing two other rounds' cards for
    // the same instance — other holders' work — instead of informing them.
    #[test]
    fn a_verdict_moves_the_solvers_card_and_informs_the_rest() {
        let (a, b, c) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let me = Uuid::from_u128(9);
        let cards = vec![(a, Some(Uuid::from_u128(7))), (b, Some(me)), (c, None)];
        assert_eq!(cards_to_settle(&cards, Some(me), false), (vec![b], vec![a, c]));
        assert_eq!(cards_to_settle(&cards[..1], None, false), (vec![a], vec![]), "a lone card is the graded one");
        // what this catches (2026-09-13): a RESOLVED instance leaving a teammate's or a
        // duplicate round's card open — Demetri kept working astropy-13453 after Joaquin's
        // fix graded resolved because his card was only "informed".
        assert_eq!(cards_to_settle(&cards, Some(me), true), (vec![a, b, c], vec![]), "resolved settles every card of the instance");
        assert_eq!(cards_to_settle(&cards, None, true), (vec![a, b, c], vec![]), "even when the solver holds none of them");
        assert_eq!(cards_to_settle(&cards, None, false), (vec![], vec![a, b, c]), "no match, several cards: move none");
    }

    // Regression: remote holders have no local runtime. Missing identity must
    // not erase their address, or erase the uncertainty of an old assignment.
    #[test]
    fn remote_holder_feedback_preserves_identity_and_historical_uncertainty() {
        let id = Uuid::from_u128(42);
        let v = failed_11749();
        let named = holder_label(id, Some("Remote teammate"), false);
        assert!(verdict_line(&v, Some(&named), &BoardMove::ReturnedToHolder)
            .contains("@Remote teammate "));
        for alias in [None, Some(""), Some("  ")] {
            let unknown = holder_label(id, alias, true);
            let line = verdict_line(&v, Some(&unknown), &BoardMove::ReturnedToHolder);
            assert!(line.contains("@00000000 (dispatch assignee; live board unavailable)"));
            assert!(!line.contains(&id.to_string()));
            assert!(line.contains("still failing: test_mutually_exclusive_group_required_options"));
        }
    }

    // what this catches: a failed grade that names no test, or no holder, or reads like a
    // score instead of an instruction (django-11749, 2026-09-07: the failing test sat in
    // the verdict file for two hours while the holder re-ran a repro that "looked good").
    fn failed_11749() -> SweVerdict {
        SweVerdict {
            instance_id: "django__django-11749".into(),
            resolved: false,
            f2p_passed: 0,
            f2p_total: 1,
            p2p_passed: 34,
            p2p_total: 34,
            gate_ok: true,
            failed_tests: vec!["test_mutually_exclusive_group_required_options".into()],
            ..Default::default()
        }
    }

    #[test]
    fn a_failed_verdict_names_the_holder_and_the_failing_tests_and_hands_the_card_back() {
        let v = failed_11749();
        let line = verdict_line(&v, Some("Joaquin"), &BoardMove::ReturnedToHolder);
        assert!(
            line.starts_with("❌ @Joaquin django__django-11749 graded: not resolved"),
            "{line}"
        );
        assert!(line.contains("still failing: test_mutually_exclusive_group_required_options"));
        assert!(line.contains("back with you as in-progress"));
        // No live holder: still a room line, never a panic, never a bare "@".
        let anon = verdict_line(&v, None, &BoardMove::ReturnedToHolder);
        assert!(anon.starts_with("❌ django__django-11749"), "{anon}");
        let resolved = SweVerdict {
            resolved: true,
            f2p_passed: 1,
            ..v
        };
        let ok = verdict_line(&resolved, Some("Joaquin"), &BoardMove::Closed);
        assert!(
            ok.starts_with("✅ django__django-11749 RESOLVED")
                && ok.ends_with("The card is closed."),
            "{ok}"
        );
    }

    // what this catches: a failed board write producing a success claim in the room
    // (Astra's review of #3868) — the grade must still be said, the move must be named
    // as failed, and neither "closed" nor "back with you" may appear.
    #[test]
    fn a_failed_board_move_is_named_in_the_line_and_never_claims_success() {
        let v = failed_11749();
        let failed = BoardMove::Failed("state machine refused Review → InProgress".into());
        let line = verdict_line(&v, Some("Joaquin"), &failed);
        assert!(
            line.contains("still failing: test_mutually_exclusive_group_required_options"),
            "{line}"
        );
        assert!(
            line.contains("could NOT be moved (state machine refused Review → InProgress)"),
            "{line}"
        );
        assert!(
            !line.contains("back with you") && !line.contains("is closed"),
            "{line}"
        );
        let resolved = SweVerdict {
            resolved: true,
            f2p_passed: 1,
            ..v
        };
        let line = verdict_line(&resolved, None, &failed);
        assert!(
            line.starts_with("✅")
                && line.contains("could NOT be moved")
                && !line.contains("is closed"),
            "{line}"
        );
    }
}

/// Which cards a verdict MOVES and which it only INFORMS — pure. The solver's live hold is the
/// graded card; with no solver match, a lone card is the graded one; otherwise every card is
/// informed and none is moved (a verdict must never close a stranger's work).
pub(crate) fn cards_to_settle(
    cards: &[(Uuid, Option<Uuid>)],
    solver: Option<Uuid>,
    resolved: bool,
) -> (Vec<Uuid>, Vec<Uuid>) {
    // A RESOLVED instance is finished EVERYWHERE. Every open card of it — the solver's,
    // a teammate's who took it over, a duplicate in another round — settles; nobody keeps
    // working a solved instance. 2026-09-13 11:2xZ: astropy-13453 was graded resolved
    // from Joaquin's checkout while Demetri held the seed-4 card; the card was only
    // "informed" and he kept working it until an operator closed it by hand. A miss
    // keeps the old shape: the solver's card returns to its holder, the rest are told.
    if resolved {
        return (cards.iter().map(|(c, _)| *c).collect(), Vec::new());
    }
    let mine: Vec<Uuid> = cards
        .iter()
        .filter(|(_, owner)| solver.is_some() && *owner == solver)
        .map(|(c, _)| *c)
        .collect();
    if !mine.is_empty() {
        let rest = cards.iter().map(|(c, _)| *c).filter(|c| !mine.contains(c)).collect();
        return (mine, rest);
    }
    if cards.len() == 1 {
        return (vec![cards[0].0], Vec::new());
    }
    (Vec::new(), cards.iter().map(|(c, _)| *c).collect())
}

/// RECONCILER: find review-state cards that have no submission and reopen them.
///
/// A card in `Review` with zero submissions is unresolvable — nobody can claim it
/// because there is nothing to review. This happens when `open_room_review_card`
/// is called with `submission = None` (e.g., the parent had no submission when
/// `work/state review` was invoked). The reconciler repairs such cards by moving
/// them back to `Open` so a holder can submit work and re-enter the normal flow.
///
/// Idempotent: only moves cards that still have zero submissions at the time of
/// inspection. Does not touch benchmark SWE review cards (those are handled by
/// verdict_board::reconcile_verdicted).
pub async fn reconcile_review_cards_without_submissions() -> u64 {
    let Some(airc) = crate::persona::operator_peer::operator_airc() else {
        continuum_base::probe!(
            class = "activity.reconciler.review_no_submission.airc_missing",
            "no operator handle to reconcile review cards without submissions"
        );
        return 0;
    };

    let board = match airc.work_board_complete(airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE).await {
        Ok(b) => b,
        Err(e) => {
            continuum_base::probe!(
                class = "activity.reconciler.review_no_submission.board_read_failed",
                error = %e.to_string(),
                "could not read work board for reconciliation"
            );
            return 0;
        }
    };

    let snap = board.snapshot();
    let mut count = 0u64;

    for card in &snap.cards {
        // Skip non-review cards.
        if !matches!(card.state, airc_lib::CardState::Review) {
            continue;
        }

        // Skip benchmark SWE review cards — those are handled by reconcile_verdicted.
        if card.title.starts_with("[bench") || card.title.starts_with("review: [bench") {
            continue;
        }

        // Check for submissions on this card.
        let has_submission = !card.submissions.is_empty();
        if has_submission {
            continue;  // This review card has a submission — it's fine.
        }

        // Found one: reopen it.
        let card_id = card.card_id.clone();
        let parent_id = card.reviews.map(|p| p.as_uuid());
        let short = card.card_id.as_uuid().to_string().chars().take(8).collect::<String>();

        continuum_base::probe!(
            class = "activity.reconciler.review_no_submission.found",
            card = %short,
            parent = ?parent_id.map(|p| p.to_string()),
            "found a review-state card with no submission — reopening to open"
        );

        // Move the card back to Open.
        if let Err(e) = crate::persona::work_board::advance::advance_card_state(
            &airc,
            card_id,
            airc_lib::CardState::Open,
            "activity_reconciler_no_submission",
            None,
        ).await {
            continuum_base::probe!(
                class = "activity.reconciler.review_no_submission.reopen_failed",
                card = %short,
                error = %e,
                "failed to reopen review card without submission"
            );
        } else {
            count += 1;
            continuum_base::probe!(
                class = "activity.reconciler.review_no_submission.reopened",
                card = %short,
                parent = ?parent_id.map(|p| p.to_string()),
                "successfully reopened review card without submission to open"
            );
        }
    }

    if count > 0 {
        continuum_base::probe!(
            class = "activity.reconciler.review_no_submission.summary",
            reopened = count,
            "review-state cards without submissions were reconciled back to open"
        );
    }

    count
}
