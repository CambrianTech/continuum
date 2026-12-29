//! Where a mind's prefill starts once she is bound (`reuse::choose`): what she holds when the prompt extends it, her
//! checkpoint when it keeps her view and changes what follows, else zero for her probe row's reason. Its own file:
//! driver.rs was at the 1,000-line limit (CLAUDE.md rule 1), so a change here moves it out rather than growing it.

use super::{basis, reuse, reuse_for, Driver, Tenure, Turn, TurnError};

impl Driver<'_, '_> {
    /// Where her prefill starts once bound (`reuse::choose`): what she holds when the prompt extends it, her
    /// checkpoint when it keeps her view and changes what follows, else zero for her probe row's reason.
    pub(super) fn resume(&mut self, turn: &mut Turn) -> Result<usize, TurnError> {
        self.agree_with_the_engine(turn)?;
        let basis = turn.basis.clone();
        let her = self.engine.active_mut().ok_or(TurnError::NoneActive)?;
        // a stream back from her saved files says what it holds once, before its first turn is kept
        if let (Some(stream), Some(keeper)) = (turn.req.stream.resident(), crate::inference::kept_turns::keeper()) {
            if let Some((generation, ids)) = her.parts_mut().tokens.restored_through() {
                keeper.holds(crate::inference::kept_turns::Held { stream, generation, ids: ids.into() }); // cold: once for a restored stream, what it held
            }
        }
        let decision = reuse_for(her, &turn.prompt, &basis, turn.visual.is_some());
        // an act following a generation of hers starts at or past it or is refused: her stream moved between her acts
        // (a rewind below it, a restore, a genes change), and prefilling what she wrote again is what it exists to end
        if let Some(seam) = turn.seam {
            if let Err(lost) = decision.require_seam(seam) {
                continuum_base::probe!(class = "persona.engine.continuation_lost", persona = %turn.id.0, request = %turn.req.request,
                    matched = decision.shared as u64, seam = seam as u64, action = ?decision.action,
                    basis_changed = her.parts().genome != basis, held_genes = her.parts().genome.sources.len() as u64,
                    requested_genes = basis.sources.len() as u64, "the selected reuse cannot continue her generation");
                return Err(TurnError::ContinuationLost(lost));
            }
        }
        let reuse::Decision { shared, action: decided } = decision;
        // her context matched and her genes did not: her blocks were computed under another phenotype, so what matched
        // is prefilled again (the M5, 2026-11-29 05:15Z: 75,919 tokens, 137 s, after a restart reweighted Atlas)
        let held = her.parts().tokens.tokens().len();
        if shared > 0 && her.parts().genome != basis {
            continuum_base::probe!(class = "persona.engine.basis_changed", persona = %turn.id.0, request = %turn.req.request, matched = shared as u64, held = held as u64, prompt = turn.rows as u64, revision = her.parts().tokens.revision().0,
                held_basis = ?her.parts().genome, turn_basis = ?basis, "her context matched under other genes: what matched is prefilled again");
        }
        turn.spent.shared_prefix_tokens = shared;
        // a prompt that extends all she holds (an append) is silent; one that leaves it inside is said, in counts
        if shared < held {
            crate::inference::engine_turn::say_diverged(crate::inference::engine_turn::EngineDiverged {
                persona: turn.id.0,
                held_tokens: held as u64,
                prompt_tokens: turn.prompt.len() as u64,
                shared_tokens: shared as u64,
            });
        }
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
        her.parts_mut().genome = basis.applied(match turn.tenure() {
            Tenure::OneOff => basis::Holder::OneOff,
            Tenure::External => basis::Holder::External,
            Tenure::Resident => basis::Holder::Resident(turn.id.0),
        });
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
        // The composer can defer a proposal. Say which immutable basis the
        // resident actually resumed under, once per resume, without paths or
        // prompt contents. Mutable in-work steps have their own receipts.
        if let Some(owner) = turn.owner() {
            continuum_base::probe!(class = "persona.engine.resident_basis", request = %turn.req.request,
                persona = %turn.id.0, owner = %owner.0, basis = %turn.basis.genes,
                applied_genes = turn.genes.len() as u64, reused = from as u64,
                "resident resumed under this adapter basis");
        }
        Ok(from)
    }
}

impl Driver<'_, '_> {
    /// Her token record against what the engine's memory holds for her. They disagree only after a defect upstream (a
    /// record that missed a landed step, a preserved pair written apart), and then every turn chosen from the record is
    /// refused: a prefill at the record's end must cut what lies past it, which a recurrent layer cannot (the M5
    /// 2026-12-12: eccc72f2 and 2f50b223 came back from a restart holding past their records and were refused ~130 times
    /// each, "the engine could not drop her positions", every swap-in a wasted switch). The engine's memory is the
    /// truth: she goes back to her deepest checkpoint both hold, or empty, and the turn is chosen from there.
    fn agree_with_the_engine(&mut self, turn: &Turn) -> Result<(), TurnError> {
        let engine = self.engine.active_holds()? as usize; // u32 to usize: lossless
        let her = self.engine.active_mut().ok_or(TurnError::NoneActive)?;
        let record = her.parts().tokens.positions().ok_or(TurnError::TooLong)?;
        // past her record an attention-only sequence is cut at the next step; a recurrent one never can be
        let agrees = engine == record || (engine > record && !self.model.has_recurrent_state());
        if agrees {
            return Ok(());
        }
        let both = engine.min(record);
        let to = match her.parts().tokens.deepest_at_or_below(both) {
            Some(end) => {
                self.rewind_to_checkpoint(end)?;
                self.record(|her| her.tokens.cut(end))?;
                end
            }
            None => {
                if let Some(her) = self.engine.active() {
                    self.let_go(her); // lessons reading her pages (`lesson_head.rs`)
                }
                self.engine.clear_active()?;
                self.record(|her| her.tokens.cut(0))?;
                0
            }
        };
        continuum_base::probe!(class = "persona.engine.record_disagreed", persona = %turn.id.0, record = record as u64, engine = engine as u64, rewound_to = to as u64,
            "her token record and the engine's memory disagreed: she went back to the deepest checkpoint both hold");
        Ok(())
    }
}
