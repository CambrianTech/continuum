//! Her turns reach her journal: one typed hand-over of every turn a resident stream serves, to the one keeper the
//! node seats (IN-PROCESS-LEARNING.md, "A lesson is the tokens she lived").
//!
//! The capture is told what it may keep and nothing more (`wire_tap`, `Keep`). Her journal is hers: it is handed her
//! whole prompt on every turn of a stream of hers, captured or not, with whether that prompt carried what only she may
//! keep, so that a lesson can later be the tokens she lived and a private chain is never staged. Nothing here is a bus:
//! no id leaves through any other path, and both calls return at once (the keeper queues; the engine never waits).

use std::sync::{Arc, OnceLock};

use continuum_persona_engine::persona::PersonaId;

use super::backends::persona_scheduler::Stream;
use super::lived::{Lived, Served};

/// Whether a prompt carried what only she may keep. Said by the owner of the prompt (cognition, on its dispatch
/// terms); a turn whose owner did not say is private.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privacy {
    /// Its owner said nothing private is in it.
    Open,
    /// It carries a thought of hers, or nobody said.
    Private,
}

impl Privacy {
    /// What an owner said, or private when it said nothing.
    pub fn said(by_owner: Option<Self>) -> Self {
        match by_owner {
            Some(said) => said,
            None => Self::Private,
        }
    }
}

/// Whether the ids handed over are all her stream took for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exact {
    /// Every row her stream holds for this turn is one of these ids, in order.
    Ids,
    /// Her prompt had rows that are not ids (an image's projected rows): the ids are not the whole of it, and a
    /// chain through this turn is broken here, never stitched.
    NotIdsAlone,
}

/// One turn of a resident stream, as it ended. `lived.sent` is `Whole` or `After`, never `Withheld`.
#[derive(Debug, Clone)]
pub struct Turn {
    pub mind: PersonaId,
    pub lived: Arc<Lived>,
    pub privacy: Privacy,
    pub exact: Exact,
}

/// What a restored stream held when its first turn since the restore began: said once, before that turn's `Turn`.
#[derive(Debug, Clone)]
pub struct Held {
    pub mind: PersonaId,
    /// The stream, the generation it ended with as it was saved, and the model, vocabulary and genes it holds them
    /// under; `prompt_tokens` is 0 (no prompt was sent) and `held` is `ids.len()`.
    pub served: Served,
    /// Every id it held, up to where the first turn begins.
    pub ids: Arc<[i32]>,
    /// Private unless every turn that wrote these ids is known to have been open: a restore knows none, so today
    /// this is always `Private` and a chain that begins here is never staged.
    pub privacy: Privacy,
    pub exact: Exact,
}

/// Why nothing can be said of a stream's earlier turns: the chain a keeper holds for it ends here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// It was restored and what it held could not be read as ids.
    RestoredUnread,
    /// A turn of it was served and its hand-over could not be made (the engine's counts disagreed).
    TurnUnsaid,
}

/// The keeper of her turns. Every method returns at once.
pub trait KeepsTurns: Send + Sync {
    fn turn(&self, turn: Turn);
    fn holds(&self, held: Held);
    fn broke(&self, mind: PersonaId, stream: Stream, why: Broken);
}

static KEEPER: OnceLock<Arc<dyn KeepsTurns>> = OnceLock::new();

/// A keeper was already seated: the node seats one, once.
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
