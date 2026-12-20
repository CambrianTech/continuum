//! What feedback a prompt shows her, placed: each block whose occurrence carries an [`Attribution`], at the message
//! that renders it, with the facts a learner needs to decide whether it may learn from it. Placed by the same rule as
//! [`super::Shown`] and [`super::Decided`]: the first `view_messages` messages of the request are this view, its head
//! and then one per block.
//!
//! Three separate facts, never folded into one verdict: that the prompt SHOWS the feedback (it is listed), whether it
//! shows it for the FIRST time ([`Showing`], the one judgement `Shown` reads too), and whether the block is the whole
//! of it as attributed (`exclusions` empty). Whether a lesson takes credit from it is the learner's decision, from
//! these; this placement grants none. Only ids and levels are reported, never the block's words. Her log (collapsed
//! oldest history) and her act's tail are not listed: neither renders feedback whole, and a learner reading a review
//! only through them has none to name.

use crate::attribution::Attribution;
use crate::cause::ElementId;
use crate::epoch::Block;
use crate::perceived::Visibility;
use super::shown::Showing;
use super::{Level, View};

/// The feedback a prompt shows.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Attributed {
    /// Every attributed block of the view, in prompt order. Empty when the view shows none.
    Placed { epoch: u64, shown: Vec<ShownAttribution> },
    /// The view is not exactly the request's leading messages, or an index does not fit: nothing is placed, and a
    /// learner reading this prompt knows its attribution is incomplete.
    Unplaced { epoch: u64 },
}

/// One attributed block of a prompt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShownAttribution {
    pub attribution: Attribution,
    /// The request message that renders it, wholly this block.
    pub message: u32,
    /// The occurrence the block renders.
    pub element: ElementId,
    /// Its version within the epoch.
    pub version: u32,
    /// The level it renders at: only `Full` is the whole of what was attributed.
    pub level: Level,
    pub showing: Showing,
    /// Why this block is not the whole, exact, sole rendering of its attribution; empty when it is.
    pub exclusions: Vec<Exclusion>,
}

/// Why an attributed block is not the whole, exact, sole rendering of its attribution: typed evidence for diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Exclusion {
    /// Rendered below its whole (a summary, a pointer, a fold, a page, a repeat): the words are not all there.
    NotWhole,
    /// Made in her mind room: sealed, never a lesson unless she shares it.
    Private,
    /// The producer could not name the feedback's outcome.
    OutcomeUnknown,
    /// A later version of the same block follows it in this prompt.
    Superseded,
    /// The same attribution is current on another block of this prompt: which one she read is not one answer.
    Ambiguous,
}

impl Attributed {
    /// How many attributed blocks the prompt shows, and how many of them whole; `None` when they could not be placed.
    pub fn counts(&self) -> Option<(usize, usize)> {
        match self {
            Self::Placed { shown, .. } => Some((shown.len(), shown.iter().filter(|entry| entry.is_whole()).count())),
            Self::Unplaced { .. } => None,
        }
    }
}

impl ShownAttribution {
    /// The whole, exact, sole rendering of its attribution.
    pub fn is_whole(&self) -> bool {
        self.exclusions.is_empty()
    }
}

impl<T: Block> View<T> {
    /// The feedback the prompt this view renders shows her, placed (see the module doc). `view_messages` is how many
    /// leading messages of the request are this view.
    pub fn attributed(&self, view_messages: usize) -> Attributed {
        let epoch = self.epoch.id();
        let events = self.epoch.events();
        let head = self.epoch.head_len();
        if view_messages != head + events.len() {
            return Attributed::Unplaced { epoch };
        }
        let mut shown: Vec<ShownAttribution> = Vec::new(); // cold: grows only by attributed blocks, a few per prompt
        for (at, event) in events.iter().enumerate() {
            let (Some(attribution), Some(element)) = (event.attribution.as_deref(), event.element) else { continue };
            let Ok(message) = u32::try_from(head + at) else { return Attributed::Unplaced { epoch } };
            let mut exclusions = Vec::new(); // cold: per attributed block
            if event.level != Level::Full {
                exclusions.push(Exclusion::NotWhole);
            }
            if event.visibility == Visibility::Private {
                exclusions.push(Exclusion::Private);
            }
            if let Attribution::Review(review) = attribution {
                if review.outcome == crate::attribution::ReviewOutcome::Unknown {
                    exclusions.push(Exclusion::OutcomeUnknown);
                }
            }
            if events[at + 1..].iter().any(|later| later.source == event.source) {
                exclusions.push(Exclusion::Superseded);
            }
            shown.push(ShownAttribution { attribution: *attribution, message, element, version: event.version, level: event.level, showing: self.served.showing(at, event), exclusions });
        }
        // An attribution current on two blocks is ambiguous on both.
        let current = |entry: &ShownAttribution| !entry.exclusions.contains(&Exclusion::Superseded);
        let ambiguous: Vec<bool> = shown.iter().map(|entry| current(entry) && shown.iter().filter(|other| current(other) && other.attribution == entry.attribution).count() > 1).collect(); // cold: quadratic in the few attributed blocks
        for (entry, ambiguous) in shown.iter_mut().zip(ambiguous) {
            if ambiguous {
                entry.exclusions.push(Exclusion::Ambiguous);
            }
        }
        Attributed::Placed { epoch, shown }
    }
}
