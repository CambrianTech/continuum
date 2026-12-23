use super::*;
use crate::attribution::{Attribution, Bytes, ReviewId, ReviewOutcome, ReviewRef, SubmissionId};

/// Review `id` of submission `submission`, its words the first `words` bytes of its block.
fn review(id: u128, submission: u128, outcome: ReviewOutcome, words: Option<u32>) -> Attribution {
    let review = ReviewRef { review: ReviewId::from_u128(id), submission: SubmissionId::from_u128(submission), outcome };
    Attribution::Review { review, evidence: words.map(|end| Bytes { start: 0, end }) }
}

fn placed(view: &View<String>) -> Vec<ShownAttribution> {
    match view.attributed(view.render().count()) {
        Attributed::Placed { shown, .. } => shown,
        Attributed::Unplaced { .. } => Vec::new(),
    }
}

fn exclusions_of(shown: &[ShownAttribution], attribution: Attribution) -> Vec<&[Exclusion]> {
    shown.iter().filter(|entry| entry.attribution == attribution).map(|entry| entry.exclusions.as_slice()).collect() // cold: a test's read
}

// what this catches: a learner unable to name the review a prompt showed except by reading its words, or naming the
// wrong one (goal 8, Codex's review of #6496, 2026-12-20): two reviews in identical words are two attributions; a
// re-rendered review leaves its older block superseded; unchanged bytes now standing for no review report none; a newer
// review of the same submission replaces the older; one review current on two blocks is ambiguous even when they
// disagree on its outcome; a view that is not the request's leading messages places nothing.
#[test]
fn a_prompt_names_the_feedback_it_shows_by_identity_and_says_why_a_block_is_not_current() -> Result<(), GrantMismatch> {
    let mut work = Fake::new("work", 1);
    let (a, b) = (review(1, 7, ReviewOutcome::Failed, Some(7)), review(2, 8, ReviewOutcome::Failed, Some(7)));
    work.push_attributed("review:1", "verdict FAILED: the test asserts on error text", Some(a));
    work.push_attributed("review:2", "verdict FAILED: the test asserts on error text", Some(b));
    work.push("card", "my card");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["head".into()], &[&work as &dyn Source<String>], all_full)?;
    let shown = placed(&view);
    assert_eq!(shown.iter().map(|s| (s.attribution, s.message, s.is_whole())).collect::<Vec<_>>(), [(a, 1, true), (b, 2, true)], "identical words, two reviews, each whole at its message"); // cold: a test
    assert!(shown.iter().all(|s| s.showing == Showing::Unknown), "nothing was served yet");
    assert_eq!(view.attributed(view.render().count() + 1), Attributed::Unplaced { epoch: view.epoch_id() });

    // Served; review 1's block re-renders, review 2's bytes now stand for no review.
    view.sent();
    work.push_attributed("review:1", "verdict FAILED: assert on the typed refusal, not its text", Some(a));
    work.push_attributed("review:2", "verdict FAILED: the test asserts on error text", None);
    view.advance(&[&work]);
    let shown = placed(&view);
    assert_eq!(shown.iter().filter(|s| s.attribution == a).map(|s| (s.exclusions.as_slice(), s.showing)).collect::<Vec<_>>(), [(&[Exclusion::Superseded][..], Showing::Again), (&[][..], Showing::First)]); // cold: a test's vector of borrows
    assert!(exclusions_of(&shown, b).is_empty(), "the same bytes now attributed to nothing are attributed to nothing");

    // A newer review of submission 7 replaces review 1, which stays in her view as what she read.
    let newer = review(3, 7, ReviewOutcome::Passed, Some(7));
    work.push_attributed("review:3", "verdict PASSED: thanks", Some(newer));
    view.advance(&[&work]);
    let shown = placed(&view);
    assert_eq!(exclusions_of(&shown, a), [vec![Exclusion::Superseded], vec![Exclusion::Replaced]]);
    assert_eq!(exclusions_of(&shown, newer), [Vec::<Exclusion>::new()]);

    // Review 3 on a second block, saying another outcome: still review 3, current twice.
    let contradicting = review(3, 7, ReviewOutcome::Failed, Some(7));
    work.push_attributed("review:3-again", "verdict FAILED, repeated", Some(contradicting));
    view.advance(&[&work]);
    let shown = placed(&view);
    assert_eq!(exclusions_of(&shown, newer), [vec![Exclusion::Ambiguous]]);
    assert_eq!(exclusions_of(&shown, contradicting), [vec![Exclusion::Ambiguous]]);
    Ok(())
}

// what this catches: a block that cannot teach the correction offered as if it could (Codex's review of #6496): a
// pointer is not the reviewer's words, a header with no words of the reviewer's has no evidence, a range outside the
// block's bytes is not in it, and an outcome the producer could not name says so; a private review is counted and never
// named, so its identity leaves her view no more than its words do; a view read back from disk keeps attribution while
// its first showing is unknown until it is served again.
#[test]
fn a_block_that_cannot_teach_the_correction_says_why_and_a_private_one_is_never_named() -> Result<(), Box<dyn std::error::Error>> {
    let mut work = Fake::new("work", 1);
    let collapsed = review(1, 7, ReviewOutcome::Failed, Some(7));
    let header_only = review(2, 8, ReviewOutcome::Failed, None);
    let outside = review(3, 9, ReviewOutcome::Failed, Some(999));
    let unknown = review(4, 10, ReviewOutcome::Unknown, Some(7));
    // Kept whole first, so the lowered review is not her oldest history (which her log holds, and names nothing).
    work.push("card", "my card");
    work.push_attributed("review:1", &"the reviewer's words ".repeat(40), Some(collapsed));
    work.push_attributed("review:2", "[my work] verdict: FAILED", Some(header_only));
    work.push_attributed("review:3", "verdict FAILED: short", Some(outside));
    work.push_attributed("review:4", "an outcome this build cannot name", Some(unknown));
    work.push_attributed("review:5", "verdict FAILED: a private review", Some(review(5, 11, ReviewOutcome::Failed, Some(7))));
    work.push_private("review:5", "verdict FAILED: a private review");
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&work as &dyn Source<String>], all_full)?;
    view.sent();
    let lowered = std::collections::HashMap::from([(key("work", "review:1"), Level::Pointer)]);
    view.relay(&crate::cost::Chars, &[&work], &lowered)?;
    let reasons = |view: &View<String>| {
        placed(view).into_iter().map(|s| (s.attribution, s.exclusions)).collect::<Vec<_>>() // cold: a test
    };
    let expected = vec![
        (collapsed, vec![Exclusion::NotWhole]),
        (header_only, vec![Exclusion::NoEvidence]),
        (outside, vec![Exclusion::EvidenceNotInBlock]),
        (unknown, vec![Exclusion::OutcomeUnknown]),
    ];
    assert_eq!(reasons(&view), expected, "review 5 is private: never named");
    let private_named = |view: &View<String>| view.epoch.events().iter().any(|event| event.visibility == crate::perceived::Visibility::Private && event.attribution.is_some());
    assert!(!private_named(&view), "no private block keeps an attribution, so none is saved");

    // A range must be whole characters of the block (Codex's negative control on #6496): "é" is two bytes, so 0..1
    // splits it and 0..2 is it.
    let split = review(6, 12, ReviewOutcome::Failed, Some(1));
    let whole_char = review(7, 13, ReviewOutcome::Failed, Some(2));
    work.push_attributed("review:6", "é: split", Some(split));
    work.push_attributed("review:7", "é: whole", Some(whole_char));
    view.advance(&[&work]);
    let shown = placed(&view);
    assert_eq!(exclusions_of(&shown, split), [vec![Exclusion::EvidenceNotInBlock]]);
    assert_eq!(exclusions_of(&shown, whole_char), [Vec::<Exclusion>::new()]);

    // Ids past u64 survive the round trip (board ids are 128-bit uuids).
    let high = review(u128::MAX - 1, u128::MAX, ReviewOutcome::Failed, Some(7));
    work.push_attributed("review:high", "verdict FAILED: high-bit ids", Some(high));
    view.advance(&[&work]);
    let restored: View<String> = serde_json::from_str(&serde_json::to_string(&view)?)?; // boundary: disk format, the checkpoint read back
    assert_eq!(exclusions_of(&placed(&restored), high), [Vec::<Exclusion>::new()], "a 128-bit review id reads back as itself");
    assert_eq!(reasons(&restored), reasons(&view), "attribution is kept with the view");
    assert!(placed(&restored).iter().all(|s| s.showing == Showing::Unknown), "a restored view does not know what was served");
    assert!(!private_named(&restored));
    // And at her next request from the restored view (Codex on #6496 at ba303a6115: save, reload, next request): the
    // private review is still in her sources, and still nothing she keeps or places names it.
    let mut next = restored;
    next.advance(&[&work]);
    assert!(!private_named(&next), "the next request after a reload names no private block");
    let private_review = review(5, 11, ReviewOutcome::Failed, Some(7));
    assert!(placed(&next).iter().all(|s| s.attribution != private_review), "nor is it placed for a reader");

    Ok(())
}

// what this catches: a saved attribution read as something it is not (Codex's block on #6496: a lenient reader dropped
// every valid one). One small event, its saved text edited in place with every other byte kept: without the field it
// is an event saved before attributions, naming none; with a value that is not an attribution its decode fails loudly.
#[test]
fn a_saved_event_without_attribution_names_none_and_a_malformed_one_is_refused() -> Result<(), serde_json::Error> {
    let event = crate::epoch::Event { source: SourceId::new("work", "review:1"), element: None, level: Level::Full, version: 0, text: "verdict".to_owned(), retired: false, visibility: crate::perceived::Visibility::Shared, attribution: None }; // cold: a test
    let saved = serde_json::to_string(&event)?; // boundary: disk format, one saved event
    assert!(saved.contains(",\"attribution\":null"), "{saved}");
    let older: crate::epoch::Event = serde_json::from_str(&saved.replace(",\"attribution\":null", ""))?; // boundary: disk format, as saved before attributions
    assert_eq!(older, event, "an event saved before attributions names none");
    let malformed = saved.replace("\"attribution\":null", "\"attribution\":{\"Course\":{\"lesson\":1}}");
    assert!(serde_json::from_str::<crate::epoch::Event>(&malformed).is_err(), "an attribution that is not one is refused, never read as none");
    Ok(())
}
