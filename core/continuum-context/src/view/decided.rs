//! What a cache decision laid down again, said to the prompts that carry it: the messages that render history the
//! engine was served before the decision, and the messages that joined her view after it. The engine intersects
//! them with the tokens it actually prefills, so a turn after a collapse says how much of its fresh prefill the
//! decision caused, how much arrived since, and how much it cannot say (#6479: three collapses on the M5,
//! 2026-12-20, predicted 9,552 / 66,287 / 17,729 tokens against 23,432 / 102,622 / 32,125 fresh, the difference
//! unattributable because a turn's fresh count mixed all three).
//!
//! Positive ranges only. A block is named retained when the engine was served its occurrence before this start, in
//! these bytes or others (a lowered level is still her history laid down again). Never named: an occurrence the
//! engine never served (it arrived before the decision and is shown for the first time, `view/shown.rs`), a block
//! with no occurrence, and every block of a view whose serving is unknown. What is not named is not replay and not
//! an arrival: it stays the reader's residual.

use std::ops::Range;

use crate::epoch::Block;
use super::View;

/// A cache decision as its epoch holds it: which of the events it laid down are her served history, and how many
/// events the start held, so everything after them arrived later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Decision {
    /// Event ranges of this epoch, ascending and disjoint.
    retained: Vec<Range<usize>>,
    /// The epoch's event count when the decision was carried out.
    events: usize,
}

/// What a prompt carries of the cache decision that started its epoch.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Decided {
    /// Indices into the request's messages. `retained`: ascending, disjoint, each message wholly served history the
    /// decision laid down again. `arrivals`: the view's messages that joined it after the decision, after every
    /// retained range; empty when nothing has. Her act's tail past the view (its clock, its ask) is in neither: it
    /// is no event of her view, and stays the reader's residual.
    Placed { epoch: u64, retained: Vec<Range<u32>>, arrivals: Range<u32> },
    /// The decision stands, and its blocks cannot be placed in this prompt (the view is not exactly its leading
    /// messages, or an index does not fit): a comparison against it is incomplete, and says so.
    Unplaced { epoch: u64 },
}

impl<T: Block> View<T> {
    /// Record the decision that just started this epoch, keeping the first `kept` events out of it: the engine
    /// holds them as they are, so the decision laid nothing down for them.
    pub(super) fn decide(&mut self, kept: usize) {
        let events = self.epoch.events();
        let mut retained: Vec<Range<usize>> = Vec::new(); // cold: once per cache decision
        for (at, event) in events.iter().enumerate().skip(kept) {
            if !self.served.served_before(event) {
                continue;
            }
            match retained.last_mut() {
                Some(last) if last.end == at => last.end = at + 1,
                _ => retained.push(at..at + 1),
            }
        }
        self.decision = Some(Decision { retained, events: events.len() });
    }

    /// The decision that started this epoch, placed in a prompt whose first `view_messages` messages are this view
    /// (its head, then one per block). `None` once a prompt carrying it was served ([`View::sent`]), and for an epoch
    /// no cache decision started.
    pub fn decided(&self, view_messages: usize) -> Option<Decided> {
        let decision = self.decision.as_ref()?;
        let epoch = self.epoch.id();
        let head = self.epoch.head_len();
        if view_messages != head + self.epoch.events().len() {
            return Some(Decided::Unplaced { epoch });
        }
        let message = |event: usize| u32::try_from(head + event).ok();
        let retained: Option<Vec<Range<u32>>> =
            decision.retained.iter().map(|range| Some(message(range.start)?..message(range.end)?)).collect(); // cold: once per prompt that carries a cache decision
        Some(match (retained, message(decision.events), message(self.epoch.events().len())) {
            (Some(retained), Some(from), Some(end)) => Decided::Placed { epoch, retained, arrivals: from..end },
            _ => Decided::Unplaced { epoch },
        })
    }
}
