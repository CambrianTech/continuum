//! A state that ends and returns unchanged within an epoch: its whole still stands above, so it returns as its pointer.
use super::*;

// what this catches: a state re-sending its whole on every return within one epoch. 2f50b223 (the M5, 2026-12-16)
// held one 28,533-char room-wall post six times, once per return to its room, each unretired: 171k chars of one post.
#[test]
fn a_state_returning_unchanged_arrives_as_its_pointer_and_a_changed_one_whole() -> Result<(), GrantMismatch> {
    let post = "activity state: ".to_owned() + &"one round's cards ".repeat(200);
    let mut wall = Fake::states("room-wall", 5);
    wall.push("post", &post);
    let (mut view, _) = View::start(&crate::cost::Chars, vec![], &[&wall], all_full)?;
    for _ in 0..3 {
        wall.drop_item("post");
        view.advance(&[&wall]);
        wall.push("post", &post);
        view.advance(&[&wall]);
        view.advance(&[&wall]);
    }
    let shown = rendered(&view);
    assert_eq!(shown.matches(post.as_str()).count(), 1, "its whole is sent once in the epoch:\n{shown}");
    assert_eq!(shown.matches("[post ended]").count(), 3, "each leaving is said");
    assert!(shown.ends_with(&format!("[post: {} chars, reopen by key]", post.len())), "it returns at the newest end, named:\n{shown}");
    let changed = post.clone() + "and one more";
    wall.drop_item("post");
    view.advance(&[&wall]);
    wall.push("post", &changed);
    view.advance(&[&wall]);
    assert!(rendered(&view).ends_with(&changed), "a state that changed while away arrives whole");
    Ok(())
}
