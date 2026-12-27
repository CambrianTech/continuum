//! Her turns reach her journal: one typed hand-over of every turn a resident stream serves, to the one keeper the
//! node seats (IN-PROCESS-LEARNING.md, "A lesson is the tokens she lived").
//!
//! The capture is told what it may keep and nothing more (`wire_tap`, `Keep`). Her journal is hers: it is handed her
//! whole prompt on every turn of a stream of hers, captured or not, with whether its owner said the prompt was open.
//! Nothing here is a bus: no id leaves through any other path, and both calls return at once (the keeper queues; the
//! engine never waits on it).
//!
//! A turn the keeper is not told of ends its stream's chain by itself: the next act names a generation the keeper's
//! chain does not end with. So a prompt with an image's rows, a replay arm and a turn that failed need no call here.

use std::sync::{Arc, OnceLock};

use continuum_base::mind_room::Stream;

use super::lived::Lived;
use crate::ai::RequestId;

/// Whether a prompt carried what only she may keep. Said by the owner of the prompt (cognition, on its dispatch
/// terms); a turn whose owner did not say is private, and so is every turn of her mind room's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privacy {
    /// Its owner said nothing private is in it.
    Open,
    /// It carries a thought of hers, or nobody said.
    Private,
}

/// One turn of a resident stream, as it ended. `lived.sent` is `Whole` or `After`, never `Withheld`.
#[derive(Debug, Clone)]
pub struct Turn {
    pub stream: Stream,
    pub lived: Arc<Lived>,
    pub privacy: Privacy,
}

/// What a stream restored from her saved files held as its last answered generation ended: said once, before the
/// first turn it serves since. Whether her chain goes on from it is the keeper's to say, from her own file.
#[derive(Debug, Clone)]
pub struct Held {
    pub stream: Stream,
    pub generation: RequestId,
    /// Every id it held through that generation.
    pub ids: Arc<[i32]>,
}

/// The keeper of her turns. Both return at once.
pub trait KeepsTurns: Send + Sync {
    fn turn(&self, turn: Turn);
    fn holds(&self, held: Held);
}

static KEEPER: OnceLock<Arc<dyn KeepsTurns>> = OnceLock::new();

/// A keeper was already seated: the node seats one, once, before its engine serves.
#[derive(Debug, thiserror::Error)]
#[error("a keeper of her turns is already seated on this node")]
pub struct Seated;

/// Seat the node's keeper. Before it, turns are served and none is handed over.
pub fn seat(keeper: Arc<dyn KeepsTurns>) -> Result<(), Seated> {
    KEEPER.set(keeper).map_err(|_| Seated)
}

/// The seated keeper, if the node seated one.
pub(crate) fn keeper() -> Option<&'static dyn KeepsTurns> {
    KEEPER.get().map(|keeper| &**keeper)
}
