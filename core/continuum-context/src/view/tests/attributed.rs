use super::*;
use crate::attribution::{Attribution, ReviewId, ReviewOutcome, ReviewRef, SubmissionId};

fn review(id: u128, outcome: ReviewOutcome) -> Attribution {
    Attribution::Review(ReviewRef { review: ReviewId::from_u128(id), submission: SubmissionId::from_u128(7), outcome })
}

fn placed(view: &View<String>) -> Vec<ShownAttribution> {
    match view.attributed(view.render().count()) {
        Attributed::Placed { shown, .. } => shown,
        Attributed::Unplaced { .. } => Vec::new(),
    }
}

// what this catches: a learner unable to name the review a prompt showed except by reading its words, or naming the
// wrong one (goal 8, Codex's review of the producer seam, 2026-12-20): two reviews in identical words are two
// attributions; a re-rendered review leaves its older block superseded; unchanged bytes now standing for another review,
// or for none, report what they stand for now; private and collapsed blocks say why they are not whole; the same review
// current on two blocks is ambiguous; a view that is not the request's leading messages places nothing.
#[test]
fn a_prompt_names_the_feedback_it_shows_by_identity_and_says_why_a_block_is_not_whole() -> Result<(), GrantMismatch> {
    let mut work = Fake::new("work", 1);
    let (a, b) = (review(1, ReviewOutcome::Failed), review(2, ReviewOutcome::Failed));
    work.push_attributed("review:1", "verdict FAILED: the test asserts on error text", Some(a));
    work.push_attributed("review:2", "verdict FAILED: the test asserts on error text", Some(b));
    work.push("card", "my card");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["head".into()], &[&work as &dyn Source<String>], all_full)?;
    let shown = placed(&view);
    assert_eq!(shown.iter().map(|s| (s.attribution, s.message, s.is_whole())).collect::<Vec<_>>(), [(a, 1, true), (b, 2, true)], "identical words, two reviews, each whole at its message");
    assert!(shown.iter().all(|s| s.showing == Showing::Unknown), "nothing was served yet");
    assert_eq!(view.attributed(view.render().count() + 1), Attributed::Unplaced { epoch: view.epoch_id() });

    // Served; then review 1's block re-renders (its words change), review 2's bytes stand for no review now, and a
    // private review arrives.
    view.sent();
    work.push_attributed("review:1", "verdict FAILED: assert on the typed refusal, not its text", Some(a));
    work.push_attributed("review:2", "verdict FAILED: the test asserts on error text", None);
    work.push_attributed("review:3", "verdict PASSED", Some(review(3, ReviewOutcome::Passed)));
    work.push_private("review:3", "verdict PASSED");
    view.advance(&[&work]);
    let shown = placed(&view);
    let of = |attribution: Attribution| shown.iter().filter(|s| s.attribution == attribution).map(|s| (s.exclusions.clone(), s.showing)).collect::<Vec<_>>();
    assert_eq!(of(a), [(vec![Exclusion::Superseded], Showing::Again), (vec![], Showing::First)], "the older rendering is superseded; the new one is shown for the first time");
    assert!(of(b).is_empty(), "the same bytes now attributed to nothing are attributed to nothing");
    assert_eq!(of(review(3, ReviewOutcome::Passed)), [(vec![Exclusion::Private], Showing::First)]);

    // The same review current on two blocks: which one she read is not one answer.
    work.push_attributed("review:1-again", "verdict FAILED, repeated", Some(a));
    view.advance(&[&work]);
    let current: Vec<_> = placed(&view).into_iter().filter(|s| s.attribution == a && !s.exclusions.contains(&Exclusion::Superseded)).map(|s| s.exclusions).collect();
    assert_eq!(current, [vec![Exclusion::Ambiguous], vec![Exclusion::Ambiguous]]);
    Ok(())
}

// what this catches: a collapsed or unknown-outcome review offered as whole, and a restored view inventing what was
// first shown: a pointer is not the reviewer's words, an outcome the producer could not name says so, and a view read
// back from disk keeps each block's attribution while its first showing is unknown until it is served again.
#[test]
fn a_collapsed_review_is_not_whole_and_a_restored_view_keeps_attribution_not_first_showing() -> Result<(), Box<dyn std::error::Error>> {
    let mut work = Fake::new("work", 1);
    let (a, unknown) = (review(1, ReviewOutcome::Failed), review(2, ReviewOutcome::Unknown));
    // Kept whole first, so the lowered review is not her oldest history (which her log holds, and attributes nothing).
    work.push("card", "my card");
    work.push_attributed("review:1", &"the reviewer's words ".repeat(40), Some(a));
    work.push_attributed("review:2", "an outcome this build cannot name", Some(unknown));
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&work as &dyn Source<String>], all_full)?;
    view.sent();
    let lowered = std::collections::HashMap::from([(key("work", "review:1"), Level::Pointer)]);
    view.relay(&crate::cost::Chars, &[&work], &lowered)?;
    let exclusions = |view: &View<String>| placed(view).into_iter().map(|s| (s.attribution, s.exclusions)).collect::<Vec<_>>();
    assert_eq!(exclusions(&view), [(a, vec![Exclusion::NotWhole]), (unknown, vec![Exclusion::OutcomeUnknown])]);

    let restored: View<String> = serde_json::from_str(&serde_json::to_string(&view)?)?; // boundary: disk format, the checkpoint read back
    assert_eq!(exclusions(&restored), exclusions(&view), "attribution is kept with the view");
    assert!(placed(&restored).iter().all(|s| s.showing == Showing::Unknown), "a restored view does not know what was served");
    Ok(())
}
