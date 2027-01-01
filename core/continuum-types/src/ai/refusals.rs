//! Why a turn was refused or not finished, where the reason is told by the engine and read by whoever asked.

use super::types::{GenerationEnd, RequestId};

/// Whether a prompt carried what only she may keep. Said by the owner of the prompt (cognition, on its dispatch
/// terms); a turn whose owner did not say is private, and so is every turn of her mind room's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Privacy {
    /// Its owner said nothing private is in it.
    Open,
    /// It carries a thought of hers, or nobody said.
    Private,
}

/// Why nothing she held could be reused: each is a named cause, never a silent re-prefill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Miss {
    /// She holds nothing and has no checkpoint (a first turn, or a restart dropped her).
    Cold,
    /// The prompt diverges from her before her checkpoint's end (her view changed: a new epoch).
    Diverged,
    /// Her checkpoint was taken under other genes.
    Basis,
    /// No checkpoint is kept for her.
    NoCheckpoint,
}

/// Why an act asked to follow a generation of hers cannot: it is refused, never prefilled whole in its place;
/// her caller renders her whole prompt once (a start).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContinuationLost {
    #[error("no act of hers is held on this stream")]
    NothingHeld,
    #[error("her stream's last answered generation is {held:?}, not {asked:?}")]
    OtherGeneration { held: RequestId, asked: RequestId },
    /// No mind of hers is on this engine, bound or parked.
    #[error("no mind of hers is on this engine")]
    NotResident,
    /// A matching token prefix can still require a restart under a different basis.
    #[error("continuation needs a restart ({cause:?}): {shared} tokens matched, none reusable through seam {seam}")]
    RestartRequired { shared: usize, seam: usize, cause: Miss },
    /// Only this much history is held or recoverable at a checkpoint.
    #[error("the engine can keep {shared} tokens, short of the continuation seam at {seam}")]
    StreamMoved { shared: usize, seam: usize },
    /// The tail does not open at the end of her turn: its first token is not the template's end-of-turn, so the
    /// seam would hold her turn's end twice or never.
    #[error("the tail does not open with her turn's end")]
    SeamUnmarked,
}

/// A turn whose caller was owed a tool call and that ended without the one it asked for. Never answered as a
/// finished turn, and never repaired by writing a call for her.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallOwed {
    #[error("tool_choice required a tool call and the turn ended ({end:?}) with none; a larger max_tokens leaves room for one after her reasoning")]
    NoCall { end: GenerationEnd },
    #[error("tool_choice named one function and the turn called another ({other} of its {calls} calls)")]
    OtherTool { other: usize, calls: usize },
}
