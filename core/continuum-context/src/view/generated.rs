//! Her generated turn in her view (CONTINUUM-ENGINE section 6, "An item carries its form"): what she decoded
//! herself is in her stream exactly as decoded, her thinking and her calls, so it joins her view right where she
//! wrote it, after the tail that asked for it, and her next act appends after it. What her sources later make of
//! the same turn (her thought, her call in her next act's tail) is covered by it, never shown a second time.
//!
//! The view is the one owner of where her newest turn stands: saved with the view, so a restart resumes it as the
//! engine's saved page holds it. Before this a faculty side table held it per activity, in memory only, beside the
//! view that held the block: a restart lost it and her next prompt re-rendered her turn as text without its
//! reasoning (the M5, 2026-12-09 15:19Z: four residents rewrote 790 to 31,099 tokens each at the restart).
//!
//! Before the turn joined her view at all her next act re-rendered it as text (her thinking as user-role "(my own
//! thought)" lines, her call without its thinking), about 290 tokens of her own generation an act on the M5
//! (2026-12-02, 303ef29327: median 213, p90 535), and 2 of 95 acts kept her previous output whole.

use super::View;
use crate::cause::ElementId;
use crate::epoch::{Block, SourceId};
use crate::level::Level;
use crate::perceived::Visibility;

/// Where her newest generated turn stands in her view: its epoch, its block's place among the epoch's events, its
/// element, the generation it is (its source key) and the surface (her system and tool names) it was written under.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Placed {
    epoch: u64,
    at: usize,
    element: ElementId,
    generation: String,
    written_under: u64,
}

/// Her newest turn while it stands: its block, where it renders among her view's messages (its head first), the
/// generation it is and the surface it was written under.
pub struct HerTurn<'a, T> {
    pub block: &'a T,
    pub message_at: usize,
    pub generation: &'a str,
    pub written_under: u64,
}

impl<T: Block> View<T> {
    /// Her turn, as she generated it under `written_under`, joins her view now, after everything her last prompt
    /// held: it is in her stream already, so nothing may rewind past it ([`View::sent`]). It is her newest turn.
    pub fn generated(&mut self, id: SourceId, element: ElementId, text: T, visibility: Visibility, written_under: u64) {
        let generation = id.key().to_owned();
        // Her own turn is attributed to no feedback.
        self.epoch.observe(crate::epoch::Sighting { source: id, element: Some(element), level: Level::Full, text, visibility, attribution: None });
        self.sent_events = self.epoch.events().len();
        self.served.generated(self.epoch.events().len());
        self.generated = Some(Placed { epoch: self.epoch.id(), at: self.epoch.events().len().saturating_sub(1), element, generation, written_under });
    }

    /// Her newest generation is not the turn her view holds (she spoke, it carried media, or her stream moved past
    /// it): her next act follows no turn.
    pub fn no_turn(&mut self) {
        self.generated = None;
    }

    /// `id`, an item a source makes of her generated turn (her thought, her call), is in her view already as that
    /// turn: it never arrives on its own this epoch.
    pub fn cover(&mut self, id: SourceId) {
        self.covered.insert(id);
    }

    /// Her newest turn while it stands as her view's block for it: the same epoch, its block at its place and not
    /// retired since. Her view only appends within an epoch, so standing means everything before it is what her
    /// stream holds.
    pub fn her_turn(&self) -> Option<HerTurn<'_, T>> {
        let placed = self.generated.as_ref().filter(|placed| placed.epoch == self.epoch.id())?;
        let events = self.epoch.events();
        let block = events.get(placed.at).filter(|event| event.element == Some(placed.element) && !event.retired)?;
        if events[placed.at..].iter().any(|event| event.source == block.source && event.retired) {
            return None;
        }
        Some(HerTurn { block: &block.text, message_at: self.epoch.head_len() + placed.at, generation: &placed.generation, written_under: placed.written_under })
    }
}
