//! The validator for SAGE-MEDIA "A picture in her view": a picture is an item of the one codec, so her view gives it
//! its levels, its order and its ceiling with no second fit. A size here stands for rows; the cost model counts it as
//! it counts text. Nothing in this file is a picture source: it proves what one inherits before one is written.
use super::*;
use crate::epoch::SourceId;
use crate::level::Level;
use std::collections::HashMap;

/// One camera's pictures, oldest first, each by its capture key and capture time: native rows at the asked size, a
/// reduced form of the same field, and a handle naming the observation and when it was taken.
struct Sight(Vec<(&'static str, &'static str)>);

fn rows(key: &str) -> String {
    format!("<{key} ") + &"r".repeat(2_304) + ">"
}
fn reduced(key: &str) -> String {
    format!("<{key} reduced ") + &"r".repeat(576) + ">"
}
fn handle(key: &str, taken: &str) -> String {
    format!("[sight {key}, taken {taken}, look again to reopen]")
}

impl Source<String> for Sight {
    fn name(&self) -> &str {
        "sight"
    }
    fn priority(&self) -> u8 {
        1
    }
    fn items(&self) -> Vec<Item<String>> {
        self.0.iter().map(|(key, taken)| item(*key, rows(key), Some(reduced(key)), Some(handle(key, taken)))).collect() // cold: a fixture only tests call
    }
    fn fold(&self, _folded: &[Item<String>]) -> Option<String> {
        None // a handle always reopens by a look; nothing folds below it here
    }
}

fn three() -> Sight {
    Sight(vec![("cam@1", "03:17:01Z"), ("cam@2", "03:17:02Z"), ("cam@3", "03:17:03Z")])
}

fn question() -> Fake {
    let mut ask = Fake::new("ask", 9);
    ask.push("q", "peer: what is on the bench?");
    ask
}

/// Each picture's detail as her view shows it, oldest first: 2 whole, 1 reduced, 0 its handle.
fn details(view: &View<String>, sight: &Sight) -> Vec<u8> {
    let shown = rendered(view);
    sight.0.iter().map(|(key, taken)| match (shown.contains(&rows(key)), shown.contains(&reduced(key)), shown.contains(&handle(key, taken))) {
        (true, _, _) => 2,
        (false, true, _) => 1,
        (false, false, true) => 0,
        (false, false, false) => panic!("{key} left her view: a picture is never dropped while its handle reopens"),
    }).collect() // cold: a test's three pictures
}

// what this catches: a picture path that rebuilds her prompt when a frame arrives. With room, a newer picture is one
// more item at her tail and every byte she was sent stands (the FIFO law; SAGE-MEDIA "Never rewrite a served slot").
#[test]
fn with_room_a_newer_picture_appends_and_nothing_she_was_sent_moves() -> Result<(), GrantMismatch> {
    let ask = question();
    let mut sight = Sight(vec![("cam@1", "03:17:01Z"), ("cam@2", "03:17:02Z")]);
    let (mut view, _) = View::start(&crate::cost::Chars, vec![], &[&ask, &sight], all_full)?;
    view.sent();
    let before = rendered(&view);
    sight.0.push(("cam@3", "03:17:03Z"));
    view.advance(&[&ask, &sight]);
    let after = rendered(&view);
    assert!(after.starts_with(&before), "a newer picture rewrote what she was sent");
    assert!(after.ends_with(&rows("cam@3")), "it arrives whole at her tail");
    Ok(())
}

// what this catches: a second fit for pictures that reduces the newest first, drops one, or trims the question to
// seat a frame. Under four falling grants the oldest picture gives way first (reduced, then its handle), no older
// picture is ever more detailed than a newer one, none leaves her view, and the question is whole at every grant. Only
// a grant the newest alone exceeds reduces the newest, and then it arrives reduced, never as a bare handle.
#[test]
fn under_pressure_the_oldest_picture_gives_way_first_and_the_question_stands() -> Result<(), GrantMismatch> {
    let (ask, sight) = (question(), three());
    let (whole, less, least) = (rows("cam@1").len(), reduced("cam@1").len(), handle("cam@1", "03:17:01Z").len());
    // Each grant with what her view shows of the three, oldest first (Cormac on #6683: the exact steps, so a codec
    // that skipped the reduced form fails here).
    let steps = [(3 * whole, [2, 2, 2]), (2 * whole + less, [1, 2, 2]), (whole + less + least, [0, 1, 2]), (whole + 2 * least, [0, 0, 2]), (less + 2 * least, [0, 0, 1])];
    for (grant, shown) in steps {
        let (view, _) = View::start(&crate::cost::Chars, vec![], &[&ask, &sight], |claims| vec![claims[0].full, grant])?;
        assert_eq!(details(&view, &sight), shown, "at {grant}");
        assert!(rendered(&view).contains("peer: what is on the bench?"), "at {grant}: the question is whole");
        assert!(view.chars() <= claims_total(&ask) + grant, "at {grant}: her view exceeds what it was granted: {}", view.chars());
    }
    Ok(())
}

fn claims_total(ask: &Fake) -> usize {
    ask.items.iter().map(|(_, text)| text.len()).sum()
}

// what this catches: a start with room raising, in place, a picture her priced decision lowered, so everything behind
// it is read again (#6673, for text). The lowered picture stays her handle through a roomy start, nothing she was
// sent moves, and looking again is a new observation that arrives whole at her tail.
#[test]
fn a_picture_her_decision_lowered_stays_lowered_and_a_new_look_appends() -> Result<(), GrantMismatch> {
    let (ask, mut sight) = (question(), three());
    let (mut view, _) = View::start(&crate::cost::Chars, vec![], &[&ask, &sight], all_full)?;
    view.sent();
    view.relay(&crate::cost::Chars, &[&ask, &sight], &HashMap::from([(SourceId::new("sight", "cam@1"), Level::Pointer)]))?;
    view.sent();
    let held = rendered(&view);
    assert_eq!(details(&view, &sight), [0, 2, 2], "her decision lowered the oldest to its handle");
    let start = view.turn_over(&crate::cost::Chars, vec![], &[&ask, &sight], all_full)?;
    assert_eq!((start.restored_items, rendered(&view).as_str()), (0, held.as_str()), "room for it whole, and it stays as she holds it");
    view.sent();
    sight.0.push(("cam@4", "03:17:09Z"));
    view.advance(&[&ask, &sight]);
    let after = rendered(&view);
    assert!(after.starts_with(&held) && after.ends_with(&rows("cam@4")), "a new look appends whole and moves nothing");
    Ok(())
}
