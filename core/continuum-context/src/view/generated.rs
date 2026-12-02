//! Her generated turn in her view (CONTINUUM-ENGINE section 6, "An item carries its form"): what she decoded
//! herself is in her stream exactly as decoded, her thinking and her calls, so it joins her view right where she
//! wrote it, after the tail that asked for it, and her next act appends after it. What her sources later make of
//! the same turn (her thought, her call in her next act's tail) is covered by it, never shown a second time.
//!
//! Before this her next act re-rendered her turn as text (her thinking as user-role "(my own thought)" lines, her
//! call without its thinking), so her prompt diverged where her generation began and the engine prefilled it again:
//! 1,489 of each act's 1,576 fresh tokens on the M5 (2026-12-02, 303ef29327), 95%.

use super::View;
use crate::cause::ElementId;
use crate::epoch::{Block, SourceId};
use crate::level::Level;
use crate::perceived::Visibility;

/// Where her generated turn stands in her view: its epoch, its block's place among the epoch's events, its id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placed {
    epoch: u64,
    at: usize,
    id: SourceId,
}

impl<T: Block> View<T> {
    /// Her turn, as she generated it, joins her view now, after everything her last prompt held: it is in her
    /// stream already, so nothing may rewind past it ([`View::sent`]).
    pub fn generated(&mut self, id: SourceId, element: ElementId, text: T, visibility: Visibility) -> Placed {
        self.epoch.observe(id.clone(), Some(element), Level::Full, text, visibility);
        self.sent_events = self.epoch.events().len();
        Placed { epoch: self.epoch.id(), at: self.epoch.events().len().saturating_sub(1), id }
    }

    /// `id`, an item a source makes of her generated turn (her thought, her call), is in her view already as that
    /// turn: it never arrives on its own this epoch.
    pub fn cover(&mut self, id: SourceId) {
        self.covered.insert(id);
    }

    /// Whether `placed` still stands as her view's block for her turn: the same epoch, its block at its place and
    /// not retired since. Her view only appends within an epoch, so standing means everything before it is what
    /// her stream holds.
    pub fn stands(&self, placed: &Placed) -> bool {
        let events = self.epoch.events();
        self.epoch.id() == placed.epoch
            && events.get(placed.at).is_some_and(|event| event.source == placed.id && !event.retired)
            && !events[placed.at..].iter().any(|event| event.source == placed.id && event.retired)
    }

    /// Where `placed`'s block is among the messages her view renders (its head first).
    pub fn message_at(&self, placed: &Placed) -> usize {
        self.epoch.head_len() + placed.at
    }
}
