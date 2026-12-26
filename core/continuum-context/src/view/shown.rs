//! What one prompt shows her for the first time: the occurrences the engine has never served, each with the exact
//! messages that render it, so the engine can tell her new tokens from her history laid down again when it rewinds
//! her (Kimi, the 5090, 2026-12-19: her first five turns all rewound, so nothing in them was known to be new).
//!
//! Listed: a block past what the engine served of this epoch, and after a start a block whose occurrence it never
//! served. Never listed: what a start laid down again as it was served (replay), a fold block, a retire notice, her
//! log, a repeat and a page. Not known, so counted as `uncovered` and never guessed: an occurrence served before whose
//! bytes differ now (a reflow to another level, or a state that changed across the start), every block of a view
//! whose serving is unknown (restored, or never served), and a block whose message could not be placed.
//!
//! The base is what was SERVED, not what was sent: a prompt the engine refused, or an act that ended unanswered, lists
//! its occurrences again on the next prompt. Listing one the engine already holds is harmless (the engine intersects
//! the list with the rows it actually prefills); missing one is not.

use std::collections::HashSet;
use std::ops::Range;

use crate::cause::ElementId;
use crate::epoch::{Block, Event};
use super::cache::fingerprint;
use super::log::LOG;
use super::{Judged, Level, View};

/// One occurrence a prompt shows her for the first time, and the messages of that prompt that render it whole.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NewOccurrence {
    /// Indices into the request's messages, every one of them wholly this occurrence.
    pub messages: Range<u32>,
    /// The occurrence: stable across epochs and restarts, so the identity (an item key is not needed beside it).
    pub element: ElementId,
    /// Its version within `Shown::epoch`, which restarts at each epoch; `None` for her act's tail, not in her view yet.
    pub version: Option<u32>,
}

/// What a prompt shows her for the first time, in prompt order, ranges disjoint.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Shown {
    pub epoch: u64,
    pub new: Vec<NewOccurrence>,
    /// Blocks that may be new and could not be said to be: never widened into `new`.
    pub uncovered: u32,
}

/// Whether a block shows its occurrence to the engine for the first time ([`Served::showing`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Showing {
    First,
    Again,
    Unknown,
}

/// What the engine has served of her view.
#[derive(Clone, Debug, Default)]
pub(super) enum Served {
    /// A restored view, or one no prompt of which was served: nothing is known.
    #[default]
    Unknown,
    /// The first `events` of this epoch were served, and before its start these occurrences were, in these bytes.
    Through { events: usize, before: Before },
}

/// What was served before this epoch's start, of the occurrences this epoch still shows: bounded by her view.
#[derive(Clone, Debug, Default)]
pub(super) struct Before {
    occurrences: HashSet<ElementId>,
    bytes: HashSet<u64>,
}

impl Served {
    /// A prompt holding `events` of this epoch was served.
    pub(super) fn through(&mut self, events: usize) {
        *self = match std::mem::take(self) {
            Self::Unknown => Self::Through { events, before: Before::default() },
            Self::Through { before, .. } => Self::Through { events, before },
        };
    }

    /// Her own turn joined her view at `events`: she generated it, so it is no arrival. Unknown stays unknown.
    pub(super) fn generated(&mut self, events: usize) {
        if let Self::Through { events: served, .. } = self {
            *served = events;
        }
    }

    /// Whether the engine was served `event`'s occurrence before this epoch's start, in these bytes or others: her
    /// history, which a start lays down again. `false` for an occurrence never served, a block with no occurrence,
    /// and when what was served is unknown.
    pub(super) fn served_before<T: Block>(&self, event: &Event<T>) -> bool {
        let Self::Through { before, .. } = self else { return false };
        event.element.is_some_and(|element| before.occurrences.contains(&element))
    }

    /// Whether the block at `at`, `event`, shows its occurrence for the first time. `Again`: served earlier in this
    /// epoch, or laid down again in the bytes it was served in before the start (replay). `Unknown`: an occurrence served
    /// before in other bytes, or a view whose serving is unknown. The one owner of this judgement: what a prompt shows
    /// for the first time ([`View::shown`]) and what it shows of feedback ([`View::attributed`]) both read it.
    pub(super) fn showing<T: Block>(&self, at: usize, event: &Event<T>) -> Showing {
        let Self::Through { events, before } = self else { return Showing::Unknown };
        if at < *events || before.bytes.contains(&fingerprint(&event.source, &event.text)) {
            return Showing::Again;
        }
        match event.element {
            Some(element) if !before.occurrences.contains(&element) => Showing::First,
            _ => Showing::Unknown,
        }
    }

    /// What a start carries over: nothing of the new epoch is served yet, and what `old` served stands as served
    /// before it, kept only for the occurrences `next` still shows.
    pub(super) fn carried<T: Block>(&self, old: &[Event<T>], next: &[Event<T>]) -> Self {
        let Self::Through { events, before } = self else {
            return Self::Unknown;
        };
        let shows: HashSet<ElementId> = next.iter().filter_map(|event| event.element).collect(); // cold: once per start, the ids her new epoch shows
        let mut carried = Before { occurrences: HashSet::new(), bytes: HashSet::new() };
        carried.occurrences.extend(before.occurrences.intersection(&shows));
        let was = &old[..(*events).min(old.len())];
        for event in was {
            if let Some(element) = event.element.filter(|element| shows.contains(element)) {
                carried.occurrences.insert(element);
                carried.bytes.insert(fingerprint(&event.source, &event.text));
            }
        }
        // Bytes served two epochs ago and laid down again unchanged are replay still.
        carried.bytes.extend(next.iter().map(|event| fingerprint(&event.source, &event.text)).filter(|bytes| before.bytes.contains(bytes)));
        Self::Through { events: 0, before: carried }
    }
}

/// The one message at `at` as a range; `None` when its end does not fit the index (never a wrapped range).
fn one(at: usize) -> Option<Range<u32>> {
    let start = u32::try_from(at).ok()?;
    Some(start..start.checked_add(1)?)
}

/// Whether a block at `level` can be an occurrence shown for the first time: a repeat and a page are not.
fn listed(level: &Level) -> bool {
    !matches!(level, Level::Repeat { .. } | Level::Page | Level::Folded)
}

impl<T: Block> View<T> {
    /// What the prompt this view renders shows her for the first time. `view_messages` is how many leading messages of
    /// the request are this view (its head, then one per block): when it is not exactly that, no block can be placed.
    pub fn shown(&self, view_messages: usize) -> Shown {
        let mut shown = Shown { epoch: self.epoch.id(), new: Vec::new(), uncovered: 0 };
        let events = self.epoch.events();
        let head = self.epoch.head_len();
        let placed = view_messages == head + events.len();
        let from = match &self.served {
            Served::Unknown => 0,
            Served::Through { events, .. } => *events,
        };
        for (at, event) in events.iter().enumerate().skip(from) {
            let Some(element) = event.element else { continue };
            if event.retired || event.source.source() == LOG || !listed(&event.level) {
                continue;
            }
            match (self.served.showing(at, event), one(head + at).filter(|_| placed)) {
                (Showing::Again, _) => {} // laid down again as it was served
                (Showing::First, Some(messages)) => shown.new.push(NewOccurrence { messages, element, version: Some(event.version) }),
                (Showing::First, None) | (Showing::Unknown, _) => shown.uncovered += 1,
            }
        }
        shown
    }
}

impl Shown {
    /// Her act's tail as sent, after her view: `message` is the request message showing `judged`, `exact` whether it
    /// shows exactly that (attachments riding her result make it more). Called in prompt order.
    pub fn tail<T: Block>(&mut self, message: usize, judged: &Judged<T>, exact: bool) {
        if !listed(&judged.level()) {
            return;
        }
        match one(message).filter(|_| exact) {
            Some(messages) => self.new.push(NewOccurrence { messages, element: judged.element(), version: None }),
            None => self.uncovered += 1,
        }
    }
}
