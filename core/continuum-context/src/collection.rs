//! A Collection: one list a mind perceives (recall, her thoughts, the board, the wall, what was
//! said), declared as its typed subjects and nothing about how it reaches her view.
//! CONTINUUM-ENGINE.md §6, "Collections: every list she perceives readies itself".
//!
//! Three layers, each declaring only what differs from the one above:
//! - **[`Collection`]**, the parent: what every list does by default, once (one item per subject
//!   under its [`SubjectId`], levels from the subject's shape, a fold that names its count and the
//!   command that opens it, the view's walk fitting it least important first).
//! - **A [`Family`]**: what its kind of list does differently. [`Timeline`] (events that stay what
//!   happened, in perception order), [`Standing`] (states, true only while offered), [`Ranked`]
//!   (retrieved by weight: a subject recalled again is the one it was, never a copy, and one that
//!   drops out of the top is still what she recalled, never "ended").
//! - **A leaf** (`Recall`, `Thoughts`): its subjects, and an override only for its nuance.
//!
//! Stable bytes: a leaf renders a subject's stable facts only. A time is the moment it happened,
//! never an age, so an entry never changes because time passed and her view never appends it
//! again (recall's "(heard, 2h ago)" lines re-appended the same memory as their ages ticked: 48
//! `[recall]` blocks in Benchy's prompt, the M5, 2026-12-01, 12918724fb).
//!
//! One identity: a subject another list already carries (a recalled memory of a line the
//! conversation holds) is that subject, and this list leaves it to the list that holds it.

use crate::cause::{Cause, ElementId};
use crate::epoch::Block;
use crate::levels::{self, Shape};
use crate::nav::{Expand, Node};
use crate::perceived::Visibility;
use crate::source::{Item, Source};

/// What a subject is, whichever list carries it: the one identity two lists share.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SubjectId {
    /// A line said in a room: its event id.
    Said(u128),
    /// A memory: its engram id.
    Engram(u128),
    /// Her own thought: its occurrence.
    Thought(ElementId),
}

impl SubjectId {
    /// Its key in her view: the same subject keys the same in every list.
    pub fn key(self) -> String {
        match self {
            Self::Said(id) => format!("said/{id:032x}"),
            Self::Engram(id) => format!("engram/{id:032x}"),
            Self::Thought(id) => format!("thought/{}", id.key()),
        }
    }
}

/// What a kind of list does differently from the parent's defaults.
pub trait Family {
    /// Its items are states, true only while offered, each ended once when it is no longer
    /// offered (`Source::states`). Events and recollections stay what happened.
    const STATES: bool;
}

/// Events that stay what happened, in perception order: what was said, her acts, her thoughts.
pub struct Timeline;
/// States true only while offered: the board, the roster, presence.
pub struct Standing;
/// Retrieved by weight: recall, search. A subject that drops out of the top is still what she
/// recalled; one recalled again is the same item, never a copy.
pub struct Ranked;

impl Family for Timeline {
    const STATES: bool = false;
}
impl Family for Standing {
    const STATES: bool = true;
}
impl Family for Ranked {
    const STATES: bool = false;
}

/// One list she perceives. Required: what only the leaf knows. Provided: what every list does,
/// which a leaf overrides only for its nuance.
pub trait Collection {
    type Subject;
    type Block: Block;
    type Family: Family;

    /// Its name in her view: unique among her sources.
    const NAME: &'static str;
    /// What the allocation weighs it by at a start.
    const PRIORITY: u8;

    /// Its subjects, typed, never rendered text.
    fn subjects(&self) -> Vec<Self::Subject>;
    /// What the subject is.
    fn identity(&self, subject: &Self::Subject) -> SubjectId;
    /// This occurrence, named by its producer.
    fn occurrence(&self, subject: &Self::Subject) -> ElementId;
    /// What this occurrence follows from.
    fn cause(&self, subject: &Self::Subject) -> Cause;
    /// Its stable facts: a moment, never an age; a count that moves is a tally of its own.
    fn render(&self, subject: &Self::Subject) -> String;
    /// How important it is to her, in the family's sense (recency for a timeline, weight for a
    /// ranked list): the view's walk keeps the most important whole longest.
    fn importance(&self, subject: &Self::Subject) -> u64;
    /// The text as her view's block.
    fn block(&self, text: String) -> Self::Block;
    /// The command that opens what its fold stands for.
    fn expand(&self) -> Expand;
    /// What its fold is called.
    fn label(&self) -> &'static str;

    /// A subject another list in her view carries, so this list leaves it there. Default: none.
    fn held_elsewhere(&self, _subject: &Self::Subject) -> bool {
        false
    }

    /// The subject's shape, from which its summary level is built. Default: output.
    fn shape(&self, _subject: &Self::Subject) -> Shape<'_> {
        Shape::Output
    }

    /// Its pointer level: what it is and how to reopen it. Default: its identity and the verb.
    fn pointer(&self, subject: &Self::Subject) -> Option<String> {
        Some(format!("[{} {}] — {}", self.label(), self.identity(subject).key(), self.expand()))
    }

    /// Who may read it. Default: everyone who reads her view.
    fn visibility(&self, _subject: &Self::Subject) -> Visibility {
        Visibility::Shared
    }

    /// Its items, least important first: one per subject (the first occurrence of a subject
    /// offered twice wins), without what another list holds, each at its levels.
    fn items(&self) -> Vec<Item<Self::Block>> {
        let mut subjects: Vec<(SubjectId, u64, Self::Subject)> = Vec::new();
        for subject in self.subjects() {
            let identity = self.identity(&subject);
            if self.held_elsewhere(&subject) || subjects.iter().any(|(seen, _, _)| *seen == identity) {
                continue;
            }
            subjects.push((identity, self.importance(&subject), subject));
        }
        subjects.sort_by_key(|(_, importance, _)| *importance);
        subjects
            .into_iter()
            .map(|(identity, _, subject)| {
                let full = self.render(&subject);
                let summary = levels::summarize(&full, self.shape(&subject)).map(|text| self.block(text));
                let pointer = self.pointer(&subject).map(|text| self.block(text));
                Item::whole(self.occurrence(&subject), self.cause(&subject), identity.key(), self.block(full))
                    .with_summary(summary)
                    .with_pointer(pointer)
                    .with_visibility(self.visibility(&subject))
            })
            .collect()
    }

    /// The oldest run folded: one node naming how many and the command that opens them.
    fn fold(&self, run: &[Item<Self::Block>]) -> Option<Self::Block> {
        Some(self.block(Node::new(self.label(), run.len(), self.expand()).to_string()))
    }

    /// For a family of states: the notice that supersedes an item no longer offered. Events and
    /// recollections are never ended.
    fn ended(&self, key: &str) -> Option<Self::Block> {
        <Self::Family as Family>::STATES.then(|| self.block(format!("[{} {key}: no longer shown]", self.label())))
    }
}

/// A Collection as a source of her view: every Collection gets the codec for free.
pub struct Collected<C>(pub C);

impl<C: Collection> Source<C::Block> for Collected<C> {
    fn name(&self) -> &str {
        C::NAME
    }

    fn priority(&self) -> u8 {
        C::PRIORITY
    }

    fn items(&self) -> Vec<Item<C::Block>> {
        self.0.items()
    }

    fn states(&self) -> bool {
        <C::Family as Family>::STATES
    }

    fn fold(&self, folded: &[Item<C::Block>]) -> Option<C::Block> {
        self.0.fold(folded)
    }

    fn ended(&self, key: &str) -> Option<C::Block> {
        self.0.ended(key)
    }
}

#[cfg(test)]
mod tests;
