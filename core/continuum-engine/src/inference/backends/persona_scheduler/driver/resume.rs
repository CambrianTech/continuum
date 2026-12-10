//! Where a mind's prefill starts once she is bound (`reuse::choose`): what she holds when the prompt extends it, her
//! checkpoint when it keeps her view and changes what follows, else zero for her probe row's reason. Its own file:
//! driver.rs was at the 1,000-line limit (CLAUDE.md rule 1), so a change here moves it out rather than growing it.

use super::{basis, divergence, reuse, reuse_for, Driver, Turn, TurnError};

impl Driver<'_, '_> {
    /// Where her prefill starts once bound (`reuse::choose`): what she holds when the prompt extends it, her
    /// checkpoint when it keeps her view and changes what follows, else zero for her probe row's reason.
    pub(super) fn resume(&mut self, turn: &mut Turn) -> Result<usize, TurnError> {
        let basis = turn.basis.clone();
        let her = self.engine.active_mut().ok_or(TurnError::NoneActive)?;
        let reuse::Decision { shared, action: decided } = reuse_for(her, &turn.prompt, &basis);
        // an act following a generation of hers starts at or past it or is refused: her stream moved between her acts
        // (a rewind below it, a restore, a genes change), and prefilling what she wrote again is what it exists to end
        if let Some(seam) = turn.seam {
            if !decided.keeps(seam) {
                return Err(TurnError::ContinuationLost(super::super::ContinuationLost::StreamMoved { shared, seam }));
            }
        }
        // her context matched and her genes did not: her blocks were computed under another phenotype, so what matched
        // is prefilled again (the M5, 2026-11-29 05:15Z: 75,919 tokens, 137 s, after a restart reweighted Atlas)
        let held = her.parts().tokens.tokens().len();
        if shared > 0 && her.parts().genome != basis {
            continuum_base::probe!(class = "persona.engine.basis_changed", persona = %turn.id.0, matched = shared as u64, held = held as u64, prompt = turn.prompt.len() as u64, revision = her.parts().tokens.revision().0,
                held_basis = ?her.parts().genome, turn_basis = ?basis, "her context matched under other genes: what matched is prefilled again");
        }
        turn.spent.shared_prefix_tokens = shared;
        divergence::probe(self.model, turn.id, her.parts().tokens.tokens(), &turn.prompt, shared);
        // Prefill crosses this matching prefix again: checkpoint there, for the next turn's use.
        let can_learn = match decided {
            reuse::Reuse::Rewind { from } => shared > from,
            reuse::Reuse::Restart(reuse::Miss::Diverged | reuse::Miss::NoCheckpoint) => shared > 0,
            _ => false,
        };
        if can_learn && her.parts().genome == basis && turn.boundaries.view.is_some_and(|view| shared < view) {
            turn.boundaries.learned = Some(shared);
        }
        use crate::inference::engine_turn::Start;
        let (from, start) = match decided {
            reuse::Reuse::Append { from } => (from, Start::Append),
            reuse::Reuse::Rewind { from } => match self.rewind_to_checkpoint(from) {
                Ok(()) => (from, Start::Rewind),
                Err(error) => {
                    continuum_base::probe!(class = "persona.engine.rewind_failed", persona = %turn.id.0, checkpoint_end = from as u64,
                        shared_tokens = shared as u64, error = %error, "native rewind failed; turn must prefill");
                    (0, Start::RewindRefused)
                }
            },
            reuse::Reuse::Restart(miss) => (0, Start::Restart(miss)),
        };
        let her = self.engine.active_mut().ok_or(TurnError::NoneActive)?;
        her.parts_mut().tokens.cut(from);
        her.parts_mut().genome = basis.applied(if turn.one_off { basis::Holder::OneOff } else { basis::Holder::Resident(turn.id.0) });
        turn.spent.reused = from;
        turn.spent.start = Some(start);
        // a boundary where her prefill starts (a follow appends at its seam) is kept now: no chunk ends there, so it
        // would never be, and an unanswered act past it could not be rewound to her answer (the M5 00:35Z: 2f50b223 held
        // 943 tokens past her seam at 112,591, rewound to 111,345 and prefilled 6,825 fresh)
        if let Some(kind) = turn.boundaries.at(from) {
            if !self.engine.active_mut().ok_or(TurnError::NoneActive)?.parts().tokens.keeps_at(from) {
                self.keep_checkpoint(turn, super::history::Keep::At(kind), from)?;
            }
        }
        Ok(from)
    }
}
