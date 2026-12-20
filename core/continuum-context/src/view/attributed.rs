//! What feedback a prompt shows her, placed: each block whose occurrence carries an [`Attribution`], at the message
//! that renders it, with the facts a learner needs to decide whether it may learn from it. Placed by the same rule as
//! [`super::Shown`] and [`super::Decided`]: the first `view_messages` messages of the request are this view, its head
//! and then one per block.
//!
//! Three separate facts, never folded into one verdict: that the prompt SHOWS the feedback (it is listed), whether it
//! shows it for the FIRST time ([`Showing`], the one judgement `Shown` reads too), and whether the block is the whole
//! of it as attributed (`exclusions` empty). Whether a lesson takes credit from it is the learner's decision, from
//! these; this placement grants none. Only ids, levels and byte ranges are reported, never the block's words. A private
//! block (made in her mind room) is counted and never named: its identity is her private metadata. Her log (collapsed
//! oldest history) and her act's tail are not listed: neither renders feedback whole, and a learner reading a review
//! only through them has none to name.

use std::collections::{HashMap, HashSet};

use crate::attribution::{Attribution, Identity, ReviewId, ReviewOutcome, SubmissionId};
use crate::cause::ElementId;
use crate::epoch::{Block, SourceId};
use crate::perceived::Visibility;
use super::shown::Showing;
use super::{Level, View};

/// The feedback a prompt shows.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Attributed {
    /// Every attributed block of the view that is not private, in prompt order (empty when it shows none), and how many
    /// private attributed blocks it also shows, never named.
    Placed { epoch: u64, shown: Vec<ShownAttribution>, private: u32 },
    /// The view is not exactly the request's leading messages, or an index does not fit: nothing is placed, and a
    /// learner reading this prompt knows its attribution is incomplete.
    Unplaced { epoch: u64 },
}

/// One attributed block of a prompt.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShownAttribution {
    /// What it shows, with the bytes of the block's whole that are the feedback's own words.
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
    /// Why this block cannot stand for its feedback whole, exact and current; empty when it can.
    pub exclusions: Vec<Exclusion>,
}

/// Why an attributed block cannot stand for its feedback whole, exact and current: typed evidence for diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Exclusion {
    /// Rendered below its whole (a summary, a pointer, a fold, a page, a repeat): the words are not all there.
    NotWhole,
    /// The producer could not name the feedback's outcome.
    OutcomeUnknown,
    /// The block carries no words of the reviewer's: a templated header only.
    NoEvidence,
    /// The evidence range is empty, or is not a range of whole characters inside the bytes this block renders (a body
    /// cut or replaced, or a range that splits a character).
    EvidenceNotInBlock,
    /// A later version of the same block follows it in this prompt.
    Superseded,
    /// A newer review of the same submission follows it in this prompt.
    Replaced,
    /// The same review is current on another block of this prompt: which one she read is not one answer.
    Ambiguous,
}

impl Attributed {
    /// How many attributed blocks the prompt names, and how many of them whole; `None` when they could not be placed.
    pub fn counts(&self) -> Option<(usize, usize)> {
        match self {
            Self::Placed { shown, .. } => Some((shown.len(), shown.iter().filter(|entry| entry.is_whole()).count())),
            Self::Unplaced { .. } => None,
        }
    }
}

impl ShownAttribution {
    /// The whole, exact, current rendering of its feedback.
    pub fn is_whole(&self) -> bool {
        self.exclusions.is_empty()
    }
}

impl<T: Block> View<T> {
    /// The feedback the prompt this view renders shows her, placed (see the module doc). `view_messages` is how many
    /// leading messages of the request are this view. One forward pass finds the attributed blocks; one reverse pass,
    /// from the newest block back to the oldest attributed one, finds which are current; the rest is over those few.
    pub fn attributed(&self, view_messages: usize) -> Attributed {
        let epoch = self.epoch.id();
        let events = self.epoch.events();
        let head = self.epoch.head_len();
        if view_messages != head + events.len() {
            return Attributed::Unplaced { epoch };
        }
        let mut private = 0u32;
        let mut named: Vec<usize> = Vec::new(); // cold: the attributed blocks, a few per prompt
        for (at, event) in events.iter().enumerate() {
            if event.attribution.is_none() || event.element.is_none() {
                continue;
            }
            match event.visibility {
                Visibility::Private => private = private.saturating_add(1),
                Visibility::Shared => named.push(at),
            }
        }
        let Some(&first) = named.first() else { return Attributed::Placed { epoch, shown: Vec::new(), private } };

        // Newest first: a block is superseded when a later block of its source follows it.
        let sources: HashSet<&SourceId> = named.iter().map(|&at| &events[at].source).collect(); // cold: per attributed block
        let mut seen: HashSet<&SourceId> = HashSet::with_capacity(sources.len()); // cold: per attributed block
        let mut superseded = vec![false; named.len()]; // cold: per attributed block
        let mut next = named.len();
        for at in (first..events.len()).rev() {
            let source = &events[at].source;
            if !sources.contains(source) {
                continue;
            }
            let later = !seen.insert(source);
            if next > 0 && named[next - 1] == at {
                next -= 1;
                superseded[next] = later;
            }
        }

        // Among current blocks, newest first: the newest review of each submission, and how many blocks show each review.
        let mut newest: HashMap<SubmissionId, ReviewId> = HashMap::new(); // cold: per attributed block
        let mut blocks: HashMap<Identity, u32> = HashMap::new(); // cold: per attributed block
        for (index, &at) in named.iter().enumerate().rev() {
            let Some(attribution) = events[at].attribution.as_deref() else { continue };
            if superseded[index] {
                continue;
            }
            *blocks.entry(attribution.identity()).or_insert(0) += 1;
            match attribution {
                Attribution::Review { review, .. } => {
                    newest.entry(review.submission).or_insert(review.review);
                }
            }
        }

        let mut shown = Vec::with_capacity(named.len()); // cold: per attributed block
        for (index, &at) in named.iter().enumerate() {
            let event = &events[at];
            let (Some(attribution), Some(element)) = (event.attribution.as_deref(), event.element) else { continue };
            let Ok(message) = u32::try_from(head + at) else { return Attributed::Unplaced { epoch } };
            let mut exclusions = Vec::new(); // cold: per attributed block
            if event.level != Level::Full {
                exclusions.push(Exclusion::NotWhole);
            }
            match attribution {
                Attribution::Review { review, evidence } => {
                    if review.outcome == ReviewOutcome::Unknown {
                        exclusions.push(Exclusion::OutcomeUnknown);
                    }
                    match evidence {
                        None => exclusions.push(Exclusion::NoEvidence),
                        Some(bytes) if bytes.start >= bytes.end || event.text.text().get(bytes.start as usize..bytes.end as usize).is_none() => exclusions.push(Exclusion::EvidenceNotInBlock),
                        Some(_) => {}
                    }
                    if superseded[index] {
                        exclusions.push(Exclusion::Superseded);
                    } else if newest.get(&review.submission).is_some_and(|newest| *newest != review.review) {
                        exclusions.push(Exclusion::Replaced);
                    }
                }
            }
            if !superseded[index] && blocks.get(&attribution.identity()).is_some_and(|count| *count > 1) {
                exclusions.push(Exclusion::Ambiguous);
            }
            shown.push(ShownAttribution { attribution: *attribution, message, element, version: event.version, level: event.level, showing: self.served.showing(at, event), exclusions });
        }
        Attributed::Placed { epoch, shown, private }
    }
}
