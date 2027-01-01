//! The hands each step of a turn acts with, and the two things a turn's owner follows through it.
//!
//! A turn's hands used to be bound once, when it began. Kimi's resumed turn on the 5090 (2026-12-28, card
//! 982806d3) began after her lease had lapsed, so it was bound to no card; the renewal took her claim again
//! 39 s later, and every relative path of that turn still resolved in her home tree. A turn that claims a card
//! of its own has the same hole. So the settle asks before EACH step, and the step keeps what it was given: a
//! tool already running never changes hands. Which card she holds is the persona's to know; the settle only asks.

use async_trait::async_trait;

use super::TurnCredit;
use crate::identity::hands_context::HandsContext;

#[async_trait]
pub trait TurnHands: Send {
    /// The hands the next step acts with: a card claim's, or `None` for her default hands at home.
    async fn for_step(&mut self) -> Option<HandsContext>;
}

/// What a live turn's owner follows through it. Each is absent for a turn that has no such owner (a replay,
/// an eval, a fixture), which then keeps the hands its burst began with.
#[derive(Default)]
pub struct TurnOwner<'r, 'o> {
    /// Reconsider attention after an executed act, before the next input drain.
    pub rotate: Option<&'r mut (dyn FnMut() -> bool + Send + 'o)>,
    pub credit: Option<&'r mut (dyn TurnCredit + 'o)>,
    pub hands: Option<&'r mut (dyn TurnHands + 'o)>,
}
