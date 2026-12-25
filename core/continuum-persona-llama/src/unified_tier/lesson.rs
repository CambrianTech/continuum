//! Her rows learn in the step that serves them (MIND-PARTS.md §8c): a step that learns labels each of her prefill
//! rows with the next token her prompt holds, and those rows ride the one batch beside every other mind's rows. The
//! fork's step graph adds the loss and the backward for them, and the decode that carries the lesson's last row
//! commits one optimizer step into her shadow ([`llama::Learner::open_lesson`]). Her shadow is added on her labelled
//! rows only (the fork's `shadow_add`), so her genes and every other mind's rows serve as they would without it.

use std::sync::Arc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{Execute, Native, TierRefusal};
use llama::{Label, Learner, Shadow};

use super::{refused, Step, Tokens, UnifiedTier, TIER};

/// Her rows of a step learn: the newest `newest` of them that have a next token, into `shadow`, each counting `weight`
/// (her relevance on what she perceives). The lane sets `newest` from the measured cost (the driver.s `LearnPace`).
#[derive(Clone)]
pub struct Learns {
    pub shadow: Arc<Shadow>,
    pub weight: f32,
    pub newest: std::num::NonZeroU32,
}

impl Tokens {
    /// The token after row `i` of this step, where her prompt holds it: a sampled token's successor is not known yet.
    pub(super) fn next_after(&self, i: usize) -> Label {
        match self {
            Self::One(_) => Label::Unlabelled,
            Self::Span { of, from, .. } => match of.get(from + i + 1) {
                Some(&next) => Label::Target(next),
                None => Label::Unlabelled,
            },
        }
    }
}

fn reported(mind: MindId, reason: &'static str, refusal: impl std::fmt::Display) -> TierRefusal {
    TierRefusal { tier: TIER, mind, reason, native: Native::Reported(refusal.to_string()) } // cold: a refusal's text
}

impl UnifiedTier<'_, '_> {
    /// The one step of `steps` that learns, with its shadow made the context's trainable adapter. One shadow trains
    /// per step (the fork selects one): two learning minds in one step are refused, never one silently unlabelled.
    pub(super) fn lesson_of<'s>(&mut self, steps: &[(MindId, &'s Step)]) -> Result<Option<(MindId, &'s Learns)>, TierRefusal> {
        let mut learning = steps.iter().filter_map(|&(mind, step)| step.learns.as_ref().map(|learns| (mind, learns)));
        let Some((mind, learns)) = learning.next() else { return Ok(None) };
        if let Some((other, _)) = learning.next() {
            return Err(refused(other, "a second mind's lesson in one step: one shadow trains per step"));
        }
        if self.learning.is_some() {
            return Err(refused(mind, "a walk is open on this context: its shadow stays the one selected until it ends"));
        }
        if !self.training.as_ref().is_some_and(|selected| Arc::ptr_eq(selected, &learns.shadow)) {
            self.settle()?;
            // the shadow selected before is not, whatever happens next: a refusal below must never leave its name over
            // another's attachment (Codex's review: A, then a refused B, then A trained against B's attachment, and a
            // release of B skipped its detach)
            self.training = None;
            let selected = self
                .ctx
                .set_loras(&[(learns.shadow.adapter.as_ref(), 1.0)])
                .map_err(|message| reported(mind, "the engine refused her shadow", message))
                .and_then(|()| Learner::new(self.ctx).select(&learns.shadow).map_err(|refusal| reported(mind, "the engine could not train her shadow", refusal)));
            if let Err(refusal) = selected {
                // nothing half-attached stays: the context serves under its stable genes until a selection succeeds
                self.ctx.clear_loras().map_err(|message| reported(mind, "the engine kept a shadow it could not train", message))?;
                return Err(refusal);
            }
            self.training = Some(Arc::clone(&learns.shadow));
        }
        Ok(Some((mind, learns)))
    }

    /// Open the lesson of `rows` labelled rows the next decode carries.
    pub(super) fn open_lesson(&mut self, mind: MindId, rows: std::num::NonZeroU32) -> Result<(), TierRefusal> {
        Learner::new(self.ctx).open_lesson(rows).map_err(|refusal| reported(mind, "the engine refused her lesson", refusal))
    }

    /// The open lesson's decode was refused: its partial gradient goes, nothing commits.
    pub(super) fn cancel_lesson(&mut self, mind: MindId) -> Result<(), TierRefusal> {
        Learner::new(self.ctx).cancel_lesson().map_err(|refusal| reported(mind, "the engine could not cancel her lesson", refusal))
    }
}
