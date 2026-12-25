use super::*;

/// The messages a view renders: its head, then one per block.
fn messages(view: &View<String>) -> usize {
    view.render().count()
}

fn listed(shown: &Shown) -> Vec<(u32, u32, ElementId)> {
    shown.new.iter().map(|new| (new.messages.start, new.messages.end, new.element)).collect() // cold: a test's reading of the list
}

fn id(key: &str) -> ElementId {
    ElementId::of(&[key.as_bytes()])
}

// what this catches: her history laid down again taken for new (Kimi, the 5090, 2026-12-19: five rewound turns, none
// known to hold anything new), an occurrence lost when the engine refuses a prompt or an act ends unanswered (the base
// is what was SERVED), and a view whose serving is unknown guessing instead of saying so.
#[test]
fn a_prompt_names_what_the_engine_never_served_until_it_serves_it() -> Result<(), GrantMismatch> {
    let mut results = Fake::new("results", 1);
    results.push("r1", "one");
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&results as &dyn Source<String>], all_full)?;
    let unknown = view.shown(messages(&view));
    assert_eq!((unknown.new.len(), unknown.uncovered), (0, 1), "never served: not known, and said so");
    view.sent();
    assert_eq!(view.shown(messages(&view)), Shown { epoch: view.epoch_id(), new: Vec::new(), uncovered: 0 }, "served: nothing new");

    results.push("r2", "two");
    results.push("r3", "three");
    view.advance(&[&results]);
    let first = view.shown(messages(&view));
    assert_eq!(listed(&first), [(2, 3, id("r2")), (3, 4, id("r3"))], "after her one head message, in order, one message each");
    // The engine refused that prompt: nothing was served, so the next prompt names them again with what arrived since.
    results.push("r4", "four");
    view.advance(&[&results]);
    let retried = view.shown(messages(&view));
    assert_eq!(listed(&retried), [(2, 3, id("r2")), (3, 4, id("r3")), (4, 5, id("r4"))]);
    assert_eq!(view.shown(messages(&view) + 1).uncovered, 3, "a view that is not exactly the leading messages places nothing");
    view.sent();
    assert!(view.shown(messages(&view)).new.is_empty(), "served once, never named again");
    Ok(())
}

// what this catches: a start (a collapse, a re-lay) naming everything it lays down again as new, or naming an
// occurrence she was served whose bytes moved (another level, a changed state) when only its difference is new and
// that cannot be placed.
#[test]
fn a_start_names_only_the_occurrences_never_served() -> Result<(), GrantMismatch> {
    let mut results = Fake::shaped("results", 1);
    results.push("r1", &"one ".repeat(40));
    results.push("r2", "two");
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&results as &dyn Source<String>], all_full)?;
    view.sent();
    results.push("r3", "three");
    view.relay(&crate::cost::Chars, &[&results], &std::collections::HashMap::new())?;
    assert_eq!(listed(&view.shown(messages(&view))).iter().map(|new| new.2).collect::<Vec<_>>(), [id("r3")], "replay is not new; what arrived with the start is");
    view.sent();
    // r1 lowered: served before in other bytes, so not known to be new and not named.
    let lowered = std::collections::HashMap::from([(key("results", "r1"), Level::Pointer)]);
    view.relay(&crate::cost::Chars, &[&results], &lowered)?;
    let after = view.shown(messages(&view));
    assert_eq!((after.new.len(), after.uncovered), (0, 1), "{after:?}");
    Ok(())
}

// what this catches: her newest result left out because it rides her act's tail and joins her view only once served,
// the same occurrence named again when it does, and a tail message carrying more than its item widened to cover it.
#[test]
fn her_tail_is_named_once_and_never_widened() -> Result<(), GrantMismatch> {
    let history = Fake::new("actions", 1);
    let (mut view, _) = View::start(&crate::cost::Chars, vec!["identity".into()], &[&history as &dyn Source<String>], all_full)?;
    view.sent();
    let mut tail = Fake::new("tail", 1);
    tail.push("a1", "her newest result");
    tail.push("a2", "with attachments");
    let judged = view.judge_tail(&tail, &history, |_| Level::Full);
    let mut shown = view.shown(messages(&view));
    shown.tail(5, &judged[0], true);
    shown.tail(6, &judged[1], false);
    assert_eq!((listed(&shown), shown.uncovered), (vec![(5, 6, id("a1"))], 1));
    shown.tail(u32::MAX as usize, &judged[0], true);
    assert_eq!((shown.new.len(), shown.uncovered), (1, 2), "a message whose end does not fit the index is not placed, never wrapped");
    view.append_tail(judged);
    view.sent();
    assert!(view.shown(messages(&view)).new.is_empty(), "in her view now, as served");
    Ok(())
}
