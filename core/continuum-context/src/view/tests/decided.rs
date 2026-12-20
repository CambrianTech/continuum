use super::*;

/// The messages a view renders: its head, then one per block.
fn messages(view: &View<String>) -> usize {
    view.render().count()
}

fn placed(view: &View<String>, retained: &[std::ops::Range<u32>], arrivals: std::ops::Range<u32>) -> Option<Decided> {
    Some(Decided::Placed { epoch: view.epoch_id(), retained: retained.to_vec(), arrivals }) // cold: a test's expected value
}

// what this catches: a turn after a collapse unable to say how much of its fresh prefill the decision caused
// (#6479, the M5 2026-12-20: predicted 9,552 tokens against 23,432 fresh, the difference unattributable). The
// decision names only served history it laid down again: never the blocks the engine still holds, never an
// occurrence that arrived before the decision and was never served (Codex's review: `Shown::new` is "never
// served", so its complement is not replay); what joins her view after it is the arrivals, and a decision that
// outlives the prompt that carried it would bill every later act to an old collapse (Codex's review of #6493).
#[test]
fn a_decision_names_the_served_history_it_laid_down_and_what_arrived_since() -> Result<(), GrantMismatch> {
    let mut results = Fake::shaped("results", 1);
    results.push("r1", &"one ".repeat(40));
    results.push("r2", &"two ".repeat(40));
    results.push("r3", "three");
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results as &dyn Source<String>], all_full)?;
    assert_eq!(view.decided(messages(&view)), None, "an epoch no cache decision started carries none");
    view.sent();

    // r4 arrives before the decision and was never served; the decision lowers r2 and keeps r1 as the engine holds it.
    results.push("r4", "four");
    let lowered = std::collections::HashMap::from([(key("results", "r2"), Level::Pointer)]);
    let relaid = view.relay(&crate::cost::Chars, &[&results], &lowered)?;
    assert_eq!(relaid.kept_blocks, 1, "r1 is held as it is");
    // messages: 0 r1 (kept), 1 r2 (lowered: served history in other bytes), 2 r3 (laid down again), 3 r4 (never served).
    assert_eq!(view.decided(messages(&view)), placed(&view, &[1..3], 4..4), "nothing has arrived since");
    assert_eq!(view.decided(messages(&view) + 1), Some(Decided::Unplaced { epoch: view.epoch_id() }), "a view that is not exactly the leading messages places nothing");

    // What joins her view after the decision is an arrival, and changes nothing the decision named. A prompt the
    // engine refused, or a refit of it, was not served: the next prompt carries the same decision.
    results.push("r5", "five");
    view.advance(&[&results]);
    assert_eq!(view.decided(messages(&view)), placed(&view, &[1..3], 4..5), "r5 is message 4");
    assert_eq!(view.decided(messages(&view)), placed(&view, &[1..3], 4..5), "asked again for a refit: unchanged");

    // Served: her next act's prompt appends to what the engine holds, and is no cost of this decision.
    view.sent();
    results.push("r6", "six");
    view.advance(&[&results]);
    assert_eq!(view.decided(messages(&view)), None, "served once, never claimed again");
    Ok(())
}

// what this catches: a view whose serving is unknown (restored, or never served) claiming its whole start as
// replay: nothing is known to be her served history, so nothing is named and the residual is the reader's.
#[test]
fn a_decision_on_a_view_never_served_names_no_history() -> Result<(), GrantMismatch> {
    let mut results = Fake::shaped("results", 1);
    results.push("r1", &"one ".repeat(40));
    results.push("r2", "two");
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results as &dyn Source<String>], all_full)?;
    let lowered = std::collections::HashMap::from([(key("results", "r1"), Level::Pointer)]);
    view.relay(&crate::cost::Chars, &[&results], &lowered)?;
    assert_eq!(view.decided(messages(&view)), placed(&view, &[], 2..2));
    Ok(())
}
