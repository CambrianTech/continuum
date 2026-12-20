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

/// Every saved attribution in a view's saved form, rewritten by `rewrite` (the test's stand-in for another build).
fn rewrite_saved(saved: &mut serde_json::Value, rewrite: &mut dyn FnMut(&mut serde_json::Map<String, serde_json::Value>)) {
    match saved {
        serde_json::Value::Object(fields) => {
            if fields.get("attribution").is_some_and(|value| !value.is_null()) {
                rewrite(fields);
            }
            fields.values_mut().for_each(|value| rewrite_saved(value, rewrite));
        }
        serde_json::Value::Array(values) => values.iter_mut().for_each(|value| rewrite_saved(value, rewrite)),
        _ => {}
    }
}

fn exclusions_of(shown: &[ShownAttribution], attribution: Attribution) -> Vec<Vec<Exclusion>> {
    shown.iter().filter(|entry| entry.attribution == attribution).map(|entry| entry.exclusions.clone()).collect() // cold: a test's read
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
    assert_eq!(shown.iter().map(|s| (s.attribution, s.message, s.is_whole())).collect::<Vec<_>>(), [(a, 1, true), (b, 2, true)], "identical words, two reviews, each whole at its message");
    assert!(shown.iter().all(|s| s.showing == Showing::Unknown), "nothing was served yet");
    assert_eq!(view.attributed(view.render().count() + 1), Attributed::Unplaced { epoch: view.epoch_id() });

    // Served; review 1's block re-renders, review 2's bytes now stand for no review.
    view.sent();
    work.push_attributed("review:1", "verdict FAILED: assert on the typed refusal, not its text", Some(a));
    work.push_attributed("review:2", "verdict FAILED: the test asserts on error text", None);
    view.advance(&[&work]);
    let shown = placed(&view);
    assert_eq!(shown.iter().filter(|s| s.attribution == a).map(|s| (s.exclusions.clone(), s.showing)).collect::<Vec<_>>(), [(vec![Exclusion::Superseded], Showing::Again), (vec![], Showing::First)]);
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
        placed(view).into_iter().map(|s| (s.attribution, s.exclusions)).collect::<Vec<_>>()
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

    // A view saved before attributions were kept names none and restores whole; a saved attribution that is not one
    // fails the decode loudly, never read as none (Codex's block on #6496: a lenient reader silently dropped every
    // valid one, its 128-bit ids unreadable through serde's untagged buffer).
    let mut saved = serde_json::to_value(&view)?; // boundary: disk format, the checkpoint as an older build wrote it
    rewrite_saved(&mut saved, &mut |fields| drop(fields.remove("attribution")));
    let older: View<String> = serde_json::from_value(saved)?; // boundary: disk format, read back by this build
    assert!(placed(&older).is_empty(), "a view saved before attributions names none");
    assert_eq!(older.render().count(), view.render().count(), "and restores whole");
    let mut saved = serde_json::to_value(&view)?; // boundary: disk format, a malformed checkpoint
    rewrite_saved(&mut saved, &mut |fields| drop(fields.insert("attribution".into(), serde_json::json!({ "Course": { "lesson": 1 } }))));
    assert!(serde_json::from_value::<View<String>>(saved).is_err(), "an attribution that is not one is refused, never read as none");
    Ok(())
}
