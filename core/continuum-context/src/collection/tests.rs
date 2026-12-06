//! The parent's defaults proven on two leaves as different as lists get: recall (ranked by weight,
//! shared, a subject another list may already carry) and her thoughts (in perception order,
//! private). Each declares only its subjects; neither overrides how it reaches her view.

use super::*;
use crate::cause::Origin;
use crate::view::{Claim, GrantMismatch, View};

#[derive(Clone)]
struct Memory {
    engram: u128,
    /// The line it was formed from, when it was heard.
    origin: Option<u128>,
    weight: u64,
    text: &'static str,
    /// When it was heard: a moment, never an age.
    heard: &'static str,
}

struct Recall {
    surfaced: Vec<Memory>,
    /// The lines the conversation holds in her view.
    conversation: Vec<u128>,
}

impl Collection for Recall {
    type Subject = Memory;
    type Block = String;
    type Family = Ranked;
    const NAME: &'static str = "recall";
    const PRIORITY: u8 = 4;

    fn subjects(&self) -> Vec<Memory> {
        self.surfaced.clone()
    }
    fn identity(&self, memory: &Memory) -> SubjectId {
        SubjectId::Engram(memory.engram)
    }
    fn occurrence(&self, memory: &Memory) -> ElementId {
        ElementId::from_u128(memory.engram)
    }
    fn cause(&self, _memory: &Memory) -> Cause {
        Cause::Root(Origin::External)
    }
    fn render(&self, memory: &Memory) -> String {
        format!("- (heard in #general, {}) \u{201c}{}\u{201d}", memory.heard, memory.text)
    }
    fn importance(&self, memory: &Memory) -> u64 {
        memory.weight
    }
    fn block(&self, text: String) -> String {
        text
    }
    fn expand(&self) -> Expand {
        Expand::verb("cognition/recall")
    }
    fn label(&self) -> &'static str {
        "memories"
    }
    fn held_elsewhere(&self, memory: &Memory) -> bool {
        memory.origin.is_some_and(|line| self.conversation.contains(&line))
    }
}

struct Thoughts(Vec<(u64, String)>);

impl Collection for Thoughts {
    type Subject = (u64, String);
    type Block = String;
    type Family = Timeline;
    const NAME: &'static str = "thoughts";
    const PRIORITY: u8 = 5;

    fn subjects(&self) -> Vec<(u64, String)> {
        self.0.clone()
    }
    fn identity(&self, thought: &(u64, String)) -> SubjectId {
        SubjectId::Thought(self.occurrence(thought))
    }
    fn occurrence(&self, thought: &(u64, String)) -> ElementId {
        ElementId::of(&[b"thought", &thought.0.to_be_bytes()])
    }
    fn cause(&self, _thought: &(u64, String)) -> Cause {
        Cause::Root(Origin::ActivityStart)
    }
    fn render(&self, thought: &(u64, String)) -> String {
        format!("- (my own thought) {}", thought.1)
    }
    fn importance(&self, thought: &(u64, String)) -> u64 {
        thought.0
    }
    fn block(&self, text: String) -> String {
        text
    }
    fn expand(&self) -> Expand {
        Expand::verb("cognition/thoughts")
    }
    fn label(&self) -> &'static str {
        "earlier thoughts"
    }
    fn visibility(&self, _thought: &(u64, String)) -> Visibility {
        Visibility::Private
    }
}

fn memory(engram: u128, weight: u64, text: &'static str) -> Memory {
    Memory { engram, origin: None, weight, text, heard: "2026-11-29 14:02Z" }
}

fn whole(claims: &[Claim]) -> Vec<usize> {
    claims.iter().map(|claim| claim.full).collect()
}

fn floor(claims: &[Claim]) -> Vec<usize> {
    claims.iter().map(|claim| claim.floor).collect()
}

// what this catches (Benchy on the M5, 2026-12-01, 12918724fb: 48 `[recall]` blocks, one memory at
// two points of one prompt): a memory re-appended because it was recalled again, ranked
// differently, or because its age ticked. Recalled again later in any order it is the item she
// holds; only a memory she has not recalled appends; one that drops out of the top is still what
// she recalled, never "ended".
#[test]
fn a_memory_recalled_again_is_the_item_she_holds_and_one_that_drops_out_is_never_ended() -> Result<(), GrantMismatch> {
    let first = Collected(Recall { surfaced: vec![memory(1, 3, "the build is green"), memory(2, 7, "Aris owns the lane")], conversation: vec![] });
    let (mut view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&first as &dyn Source<_>], whole)?;
    let again = Collected(Recall { surfaced: vec![memory(2, 2, "Aris owns the lane"), memory(1, 9, "the build is green")], conversation: vec![] });
    assert_eq!(view.advance(&[&again as &dyn Source<_>]).items, 0, "recalled again, re-ranked: nothing new");
    let newer = Collected(Recall { surfaced: vec![memory(3, 5, "the merge waits on review")], conversation: vec![] });
    assert_eq!(view.advance(&[&newer as &dyn Source<_>]).items, 1, "only the memory she had not recalled");
    let texts: Vec<&String> = view.render().collect();
    assert_eq!(texts.iter().filter(|t| t.contains("Aris owns the lane")).count(), 1);
    assert!(texts.iter().all(|t| !t.contains("no longer shown")), "a recollection is never ended");
    Ok(())
}

// what this catches: a recalled line shown again below the conversation that holds it (recall's
// text-containment dedupe, `recall_faculty.rs`). The subject is the line; the list that holds it
// keeps it, and recall's items are ordered least important first, so the view's walk keeps the
// most important whole longest.
#[test]
fn a_memory_of_a_line_the_conversation_holds_is_left_to_it_and_the_rest_rank_by_weight() {
    let heard = Memory { origin: Some(42), ..memory(4, 9, "ship it after the review") };
    let recall = Recall { surfaced: vec![memory(1, 8, "high"), heard, memory(2, 1, "low"), memory(1, 0, "high again")], conversation: vec![42] };
    let keys: Vec<String> = recall.items().iter().map(|item| item.key().to_owned()).collect();
    assert_eq!(keys, [SubjectId::Engram(2).key(), SubjectId::Engram(1).key()]);
}

// what this catches: a timeline's oldest run kept as a pointer per item (Benchy's 2,536 thought
// pointers, 78,755 tokens against a 27,333 window), or a private thought readable by others. At
// its floor the run is one node naming its count and the command that opens it; her thoughts stay
// hers.
#[test]
fn her_thoughts_are_private_in_order_and_fold_to_one_node_at_their_floor() -> Result<(), GrantMismatch> {
    let thoughts = Thoughts((0..40u64).map(|n| (n, format!("step {n}: ").repeat(20))).collect());
    let items = thoughts.items();
    assert!(items.iter().all(|item| item.visibility() == Visibility::Private));
    assert!(items.first().is_some_and(|item| item.full().contains("step 0:")), "perception order, oldest first");
    let source = Collected(thoughts);
    let (view, _) = View::start(&crate::cost::Chars, Vec::new(), &[&source as &dyn Source<_>], floor)?;
    let folds: Vec<&String> = view.render().filter(|t: &&String| t.starts_with("▸ earlier thoughts (")).collect();
    assert_eq!(folds.len(), 1, "one node: {:?}", view.render().collect::<Vec<_>>());
    assert!(folds[0].contains("`cognition/thoughts`"));
    Ok(())
}
