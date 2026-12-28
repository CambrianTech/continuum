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

/// What a recovery left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Recovered {
    Computes,
    StillFailed,
}

/// Where branched work runs ([`Execute::submit_branched`]): on `branch`, from `donor`'s state at `head`, a checkpoint
/// the donor took and still holds (`None` where the donor held nothing there, so the branch starts at 0).
#[derive(Debug)]
pub struct Branch<'h, C> {
    pub donor: MindId,
    pub branch: MindId,
    pub head: Option<&'h C>,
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

    /// After a step its device failed (out of memory): the tier computes again, its memory and every mind's storage
    /// kept (SHARED-RESOURCES.md, "A need bubbles up"). What the failed step wrote is untrusted: the caller rewinds the
    /// minds it carried. `StillFailed` takes the need a level up.
    fn recover(&mut self) -> Recovered;

    /// Her state at a stable boundary, kept beside her and reused act after act
    /// (CONTINUUM-ENGINE 4.15): a request that holds her prompt up to it prefills only what follows.
    type Checkpoint;

    /// Take `persona`'s checkpoint at her current position without moving her; her last position it
    /// holds through. Refused when she is not bound here at `epoch`; a refusal leaves no checkpoint.
    fn checkpoint(&mut self, mind: MindId, into: &mut Self::Checkpoint) -> Result<u32, TierRefusal>;

    /// What a take left of her rows when taken into her own slab ([`Self::checkpoint_into`], card ef91d28c): committed
    /// extent's rows, nothing written for a sequence that has decoded nothing, or the ordinary take's whole point.
    type KeptTake;

    /// Her state at her current position with her recurrent rows taken into an extent of her own slab (UNIFIED-PAGING.md,
    /// "A kept point is a block"): `blocks` lends one extent's worth of room — `PersonaCheckpoint::rows_bytes` is the
    /// exact length it needs — and the fork writes its rows straight there, unbinding before it returns, so `into` keeps
    /// her header only. A context with no recurrent rows takes ordinarily. Answers her last position and what the take
    /// left; a sequence that has decoded nothing holds an entry of a header with no extent. Refused like
    /// [`Self::checkpoint`]; a refusal leaves no extent kept.
    fn checkpoint_into(&mut self, mind: MindId, into: &mut Self::Checkpoint, blocks: &mut Self::Blocks) -> Result<(u32, Self::KeptTake), TierRefusal>;

    /// Put `persona` back at `from`'s position: what she holds past it is cut. Refused (and she is
    /// left as she was) when she is not bound here at `epoch` or the checkpoint is ahead of her.
    fn rewind(&mut self, mind: MindId, from: &Self::Checkpoint) -> Result<(), TierRefusal>;

    /// Put `persona` back at `from`'s position, reading her recurrent rows from `src`: the bytes a take wrote into her
    /// extent, held by the caller for this call (empty where the point was taken without state — such a point rewinds
    /// from no bytes and refuses any). What she holds past it is cut. Refused like [`Self::rewind`], leaving her as she
    /// was.
    fn rewind_from(&mut self, mind: MindId, from: &mut Self::Checkpoint, src: &[u8]) -> Result<(), TierRefusal>;

    /// `her`, bound here and holding nothing, takes `donor`'s state as it stood at `head`, a checkpoint the donor took
    /// and still holds: the prefix is held once and she prefills only what follows it (CONTINUUM-ENGINE section 6,
    /// "The pool is the page table"). Her last position it leaves her holding. That the two minds' contexts agree
    /// through `head` is the caller's proof (`SharedBlocks`), never checked here. Refused, changing nothing, when
    /// either is not bound here, she holds anything, the donor has cut at or below the checkpoint, or the tier's
    /// sequences do not share one pool.
    fn share(&mut self, donor: MindId, her: MindId, head: &Self::Checkpoint) -> Result<u32, TierRefusal>;

    /// `work` decoded on `on.branch`, a sequence bound here that holds nothing before this call and nothing after it:
    /// it takes `on.donor`'s state as it stood at `on.head` ([`Self::share`]), decodes `work` after it, and is emptied
    /// whatever the decode said. The donor's own sequence is not written, so work that changes what a row computes (a
    /// labelled row adds her shadow) leaves no cell of it in her context (IN-PROCESS-LEARNING.md, "Her work learns
    /// beside her stream"). Refused by the first step that refused; a branch that would not empty is a refusal too,
    /// since it reads the donor's pages still and the caller must end it.
    fn submit_branched(&mut self, on: Branch<'_, Self::Checkpoint>, work: Self::Work) -> Result<(), TierRefusal> {
        let Branch { donor, branch, head } = on;
        let decoded = match head {
            Some(head) => self.share(donor, branch, head).map(|_stands_at| ()),
            None => Ok(()),
        }
        .and_then(|()| self.submit(branch, work).map(|_done| ()))
        .and_then(|()| self.settle());
        let emptied = self.clear(branch);
        decoded.and(emptied)
    }

    /// Empty her sequence: she holds nothing, attention or recurrent, and her next step starts at 0.
    /// Confirmed against the engine's own memory, never assumed.
    fn clear(&mut self, mind: MindId) -> Result<(), TierRefusal>;

    /// How many positions her sequence holds, read from the engine's own memory: where her next step
    /// starts. Her token record is checked against it, never trusted alone. Refused when she is not bound here.
    fn holds(&self, mind: MindId) -> Result<u32, TierRefusal>;
}

/// Native perception shares the decode completion and service accounting.
/// Success returns the fence covering all work submitted for the bound mind.
/// On error nothing may remain in flight and the tier must retain no input.
pub trait Perceive: Execute {
    type Input;
    type Progress;
    type Failure;

    fn perceive(&mut self, mind: MindId, input: Self::Input)
        -> Result<(Self::Done, Self::Progress), Self::Failure>;
}
