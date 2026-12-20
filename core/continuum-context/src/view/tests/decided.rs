use super::*;

/// The messages a view renders: its head, then one per block.
fn messages(view: &View<String>) -> usize {
    view.render().count()
}

// what this catches: a turn after a collapse unable to say how much of its fresh prefill the decision caused
// (#6479, the M5 2026-12-20: predicted 9,552 tokens against 23,432 fresh, the difference unattributable). The
// decision names only served history it laid down again: never the blocks the engine still holds, never an
// occurrence that arrived before the decision and was never served (Codex's review: `Shown::new` is "never
// served", so its complement is not replay), and everything that joins after it is past `arrivals_from`.
#[test]
fn a_decision_names_the_served_history_it_laid_down_and_where_arrivals_begin() -> Result<(), GrantMismatch> {
    let mut results = Fake::shaped("results", 1);
    results.push("r1", &"one ".repeat(40));
    results.push("r2", &"two ".repeat(40));
    results.push("r3", "three");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&results as &dyn Source<String>], all_full)?;
    assert_eq!(view.decided(messages(&view)), None, "an epoch no cache decision started carries none");
    view.sent();
    view.take_submitted();

    // r4 arrives before the decision and was never served; the decision lowers r2 and keeps r1 as the engine holds it.
    results.push("r4", "four");
    let lowered = std::collections::HashMap::from([(key("results", "r2"), Level::Pointer)]);
    let relaid = view.relay(&crate::cost::Chars, &[&results], &lowered)?;
    assert_eq!(relaid.kept_blocks, 1, "r1 is held as it is");
    let epoch = view.epoch_id();
    // messages: 0 head, 1 r1 (kept), 2 r2 (lowered: served history in other bytes), 3 r3 (laid down again), 4 r4.
    let placed = Decided::Placed { epoch, retained: vec![2..4], arrivals_from: 5 };
    assert_eq!(view.decided(messages(&view)), Some(placed.clone()));
    assert_eq!(view.decided(messages(&view) + 1), Some(Decided::Unplaced { epoch }), "a view that is not exactly the leading messages places nothing");

    // What arrives after the decision is past the boundary, and changes nothing the decision named.
    results.push("r5", "five");
    view.advance(&[&results]);
    assert_eq!(view.decided(messages(&view)), Some(placed.clone()), "r5 is message 5: at arrivals_from");

    // A prompt sent and not served (refused, or its act ended unanswered) still carries it; a served one ends it.
    view.sent();
    assert_eq!(view.decided(messages(&view)), Some(placed), "sent is not served");
    view.take_submitted();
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
    assert_eq!(view.decided(messages(&view)), Some(Decided::Placed { epoch: view.epoch_id(), retained: Vec::new(), arrivals_from: 2 }));
    Ok(())
}
