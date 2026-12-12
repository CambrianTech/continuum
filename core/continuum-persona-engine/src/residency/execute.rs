//! [`Execute`]: the decode a tier runs for the mind bound in its execution stream. The caller hands
//! over her tokens, never a sequence id and never the backend itself: the tier decodes on the stream
//! she is bound to, so no step can write another sequence's state or start a move behind the
//! pipeline's back (Codex on #6139). The decode's completion is returned like a transfer's fence, so
//! the engine can hold a handoff until work already submitted to the device has landed.

use super::{Tier, TierRefusal};
use crate::persona::MindId;

/// One submitted decode's completion, as the tier reports it.
pub trait Completion {
    /// Whether the device has finished the work.
    fn complete(&self) -> bool;
}

/// A tier that also runs the bound mind's decode.
pub trait Execute: Tier {
    /// One step of her work: her tokens and their positions, never where she is bound.
    type Work;
    /// The completion of one submitted step.
    type Done: Completion;

    /// Submit `work` as `mind`'s decode, on the stream she is bound to. Refused when she
    /// is not bound here at that epoch.
    fn submit(&mut self, mind: MindId, work: Self::Work) -> Result<Self::Done, TierRefusal>;

    /// Submit several bound minds' work as one decode step, each on the stream she is bound to (THE-LANE-ON-SAGE.md,
    /// open question 1): output `i` is the `i`-th of them that asked for logits. Refused, submitting nothing, when one
    /// is not bound here or their work cannot share one step (different genes). A single mind's step is a batch of one.
    fn submit_batch(&mut self, steps: &[(MindId, &Self::Work)]) -> Result<Self::Done, TierRefusal>;

    /// Wait until every step submitted so far has finished on the device, so each completion it
    /// returned reports landed. A backend whose submit returns before the device finishes (libllama
    /// synchronizes only on result retrieval) waits here; the engine settles before a handoff.
    fn settle(&mut self) -> Result<(), TierRefusal>;

    /// Her state at a stable boundary, kept beside her and reused act after act
    /// (CONTINUUM-ENGINE 4.15): a request that holds her prompt up to it prefills only what follows.
    type Checkpoint;

    /// Take `persona`'s checkpoint at her current position without moving her; her last position it
    /// holds through. Refused when she is not bound here at `epoch`; a refusal leaves no checkpoint.
    fn checkpoint(&mut self, mind: MindId, into: &mut Self::Checkpoint) -> Result<u32, TierRefusal>;

    /// Put `persona` back at `from`'s position: what she holds past it is cut. Refused (and she is
    /// left as she was) when she is not bound here at `epoch` or the checkpoint is ahead of her.
    fn rewind(&mut self, mind: MindId, from: &Self::Checkpoint) -> Result<(), TierRefusal>;

    /// `her`, bound here and holding nothing, takes `donor`'s state as it stood at `head`, a checkpoint the donor took
    /// and still holds: the prefix is held once and she prefills only what follows it (CONTINUUM-ENGINE section 6,
    /// "The pool is the page table"). Her last position it leaves her holding. That the two minds' contexts agree
    /// through `head` is the caller's proof (`SharedBlocks`), never checked here. Refused, changing nothing, when
    /// either is not bound here, she holds anything, the donor has cut at or below the checkpoint, or the tier's
    /// sequences do not share one pool.
    fn share(&mut self, donor: MindId, her: MindId, head: &Self::Checkpoint) -> Result<u32, TierRefusal>;

    /// Empty her sequence: she holds nothing, attention or recurrent, and her next step starts at 0.
    /// Confirmed against the engine's own memory, never assumed.
    fn clear(&mut self, mind: MindId) -> Result<(), TierRefusal>;

    // Tiles (UNIFIED-PAGING, "the pager makes room"; card f3f7b030 slice b2): where minds share one pool of cells,
    // residency shrinks a mind by her oldest rows instead of refusing another's bind or moving a whole mind.

    /// Put `mind`'s rows at positions below `below` out to her storage (`blocks`), freeing their cells; her newer rows
    /// stay. The cells it freed. While rows of hers are out her step is refused until they are back ([`Self::fault`]).
    fn shrink(&mut self, mind: MindId, blocks: &mut Self::Blocks, below: u32) -> Result<u32, TierRefusal>;

    /// Bring `mind`'s rows out at positions at or past `from` back into free cells.
    fn restore_rows(&mut self, mind: MindId, blocks: &mut Self::Blocks, from: u32) -> Result<(), TierRefusal>;

    /// The positions of `mind`'s out of the pool that her next step needs back; `None` when all of her is in.
    fn fault(&mut self, mind: MindId) -> Option<std::ops::Range<u32>>;

    /// The pool's cells no mind holds, and the positions `mind` holds in it (`None` when she holds none or is not bound).
    fn free_cells(&mut self) -> u32;
    fn held(&mut self, mind: MindId) -> Option<std::ops::Range<u32>>;
}
