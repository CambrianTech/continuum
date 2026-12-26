//! A tiled reply kept over a stop (IN-PROCESS-LEARNING.md, "Across a stop: what is kept, and the gates"; the fork's
//! `llama-context-learn-keep.cpp`).
//!
//! Between two units a tiled reply owns only its reverse frontier: the gradient in the K/V and recurrent state of the
//! rows before it, the optimizer period's accumulated gradient, the loss sums and the cursor. Native code writes that
//! as one block of bytes ([`LearnRun::keep`]); the reply is then ended by its ordinary finish. A reply begun again on
//! the same rows with the same tile adopts the block ([`LearnRun::resume`]): its forward is replayed only up to the
//! frontier and its reverse goes on, to the update the unstopped reply makes (the fork's `WALK_LIVE_STOP`: the same
//! adapter to the bit, stopped once, twice, under a checkpoint stride and in uneven windows).
//!
//! The block is native code's own format: it is valid for the fork commit, model, backend and tile plan that wrote
//! it, which its holder records beside it. Native code refuses a block of another reply, tile plan or horizon.

use std::num::NonZeroUsize;

use super::*;

/// What an open reply holds that a stop would keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keepable {
    /// No tiled reply is open, or its reverse has trained nothing: a stop loses nothing by cancelling it.
    Nothing,
    /// It was resumed from a kept walk and no reverse tile has trained since: the kept walk is still the whole of it.
    Stands,
    /// Its reverse has trained tiles a stop would lose: a block of this size keeps them.
    New { bytes: NonZeroUsize },
}

/// A reply's reverse frontier and gradient, as native code wrote them.
#[derive(PartialEq, Eq)]
pub struct KeptWalk(Box<[u8]>);

/// Its size only: the block is megabytes of gradient.
impl std::fmt::Debug for KeptWalk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeptWalk").field("bytes", &self.0.len()).finish()
    }
}

impl KeptWalk {
    /// A block read back from where its holder kept it.
    pub fn read(bytes: Box<[u8]>) -> Self {
        Self(bytes)
    }

    /// The block, for its holder to keep.
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }
}

impl LearnRun {
    /// What this reply holds that a stop would keep. Her sequence may be saved out: nothing kept is on it.
    pub fn keepable(&self, learner: &mut Learner<'_, '_>) -> Keepable {
        if !self.state.is_running() {
            return Keepable::Nothing;
        }
        let mut bytes = 0_usize;
        let keeps = unsafe { sys::llama_opt_learn_keepable(learner.ctx.as_ptr(), &mut bytes) };
        match (keeps, NonZeroUsize::new(bytes)) {
            (sys::llama_opt_learn_keeps_LLAMA_OPT_LEARN_KEEP_NEW, Some(bytes)) => Keepable::New { bytes },
            (sys::llama_opt_learn_keeps_LLAMA_OPT_LEARN_KEEP_STANDS, _) => Keepable::Stands,
            _ => Keepable::Nothing,
        }
    }

    /// Keep what its reverse has trained. `Ok(None)` when there is nothing new to keep ([`Keepable::Nothing`] or
    /// [`Keepable::Stands`]). The reply is unchanged and still open: its owner ends it with [`LearnRun::finish`].
    pub fn keep(&self, learner: &mut Learner<'_, '_>) -> Result<Option<KeptWalk>, LearnRefusal> {
        let Keepable::New { bytes } = self.keepable(learner) else { return Ok(None) };
        let mut block = vec![0_u8; bytes.get()].into_boxed_slice();
        if unsafe { sys::llama_opt_learn_keep(learner.ctx.as_ptr(), block.as_mut_ptr().cast(), block.len()) } {
            Ok(Some(KeptWalk(block)))
        } else {
            Err(learner.refusal("learn_keep"))
        }
    }

    /// Continue `kept` in this reply, begun on the same rows with the same tile ([`LearnRun::tile`]) and not yet
    /// stepped. A refusal leaves the reply as it was begun: stepped, it learns from zero.
    pub fn resume(&mut self, learner: &mut Learner<'_, '_>, kept: &KeptWalk) -> Result<(), LearnRefusal> {
        if unsafe { sys::llama_opt_learn_resume(learner.ctx.as_ptr(), kept.0.as_ptr().cast(), kept.0.len()) } {
            Ok(())
        } else {
            Err(learner.refusal("learn_resume"))
        }
    }
}
