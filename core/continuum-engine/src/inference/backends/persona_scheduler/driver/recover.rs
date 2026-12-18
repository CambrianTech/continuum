//! A step its device failed (out of memory) is a need, never an engine's end (SHARED-RESOURCES.md, "A need bubbles up";
//! Joel, 2026-12-12: "Refusal is impossible unless you've coded it to be"). The Core recovers in place: its context
//! computes again with its memory and every mind's storage kept, each mind the failed step carried is rewound to her
//! deepest checkpoint below where it began (what the failed graph wrote is untrusted, her recurrent rows included), the
//! pager is told so the parked minds give back room, and each turn goes back through her resume. No relaunch, no
//! handover, no restore. Only a context that still fails, or fails again before any step has landed since its last
//! recovery, takes the need a level up: serving recreates the engine.
//!
//! The M5, 2026-12-12 19:26-19:41Z: each out-of-memory ended the engine, the relaunch refused every mind's resume, and
//! re-prefilling 230-495k tokens a mind filled the device again.

use continuum_persona_engine::residency::Recovered;

use super::*;

/// What recovering left the Core.
pub(super) enum Recovery {
    /// It computes again and every carried turn resumes from her checkpoint.
    Resumed,
    /// It cannot recover here: the need goes to serving.
    Up(&'static str),
}

impl Driver<'_, '_> {
    /// Recover the Core after a step its device failed, which carried the turns at `carried`.
    pub(super) fn recover_from_failure(&mut self, turns: &mut [Turn], carried: &[usize], failure: &str) -> Recovery {
        if self.recovering {
            return Recovery::Up("the device failed again before a step landed since its last recovery");
        }
        if self.engine.recover() == Recovered::StillFailed {
            return Recovery::Up("the context still fails after its backends recovered");
        }
        self.recovering = true;
        for &index in carried {
            if let Err(lost) = self.rewind_after_failure(&mut turns[index]) {
                continuum_base::probe!(class = "persona.engine.recovery_rewind", persona = %turns[index].id.0, error = %lost,
                    "a mind the failed step carried could not be rewound here: the engine is recreated for her");
                return Recovery::Up("a carried mind could not be rewound");
            }
        }
        // her pages grew until the device failed: the pager reads the room again, so parked minds give some back
        self.tell_pager(continuum_persona_llama::kv_pager::KvAct::Grew);
        let account = self.engine.tier().device_account();
        continuum_base::probe!(class = "persona.engine.device_recovered", carried = carried.len() as u64, failure = %failure,
            allocated = account.map(|account| account.allocated), working_set = account.map(|account| account.working_set),
            "the device failed a step: the Core recovered in place and rewound the minds it carried");
        Recovery::Resumed
    }

    /// A step landed: a later failure is a new need, recovered here again.
    pub(super) fn stepped_since_recovery(&mut self) {
        self.recovering = false;
    }

    /// Her blocks and history back at her deepest checkpoint below where the failed step began (none: she starts
    /// empty), and her turn waiting for her resume. A decoding turn's prompt becomes what she held through the token
    /// she had emitted, so her replay ends where her answer stands and goes on from there.
    fn rewind_after_failure(&mut self, turn: &mut Turn) -> Result<(), TurnError> {
        let began = match turn.phase {
            Phase::Waiting => return Ok(()), // nothing of hers was in the step
            Phase::Prefilling { pos } => pos,
            Phase::Decoding { pos, .. } => usize::from(pos),
        };
        let history = &mut self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens;
        let held = history.tokens().len().min(began);
        let answered = match turn.phase {
            Phase::Decoding { token, generated, .. } => Some((history.tokens()[..held].iter().copied().chain([token]).collect::<Arc<[i32]>>(), generated + 1)),
            Phase::Waiting | Phase::Prefilling { .. } => None,
        };
        let to = match history.deepest_at_or_below(held) {
            Some(end) => {
                let mut snapshot = history.take_at(end).ok_or(TurnError::NoneActive)?;
                // A cooled rung's bytes come back before the engine reads them (card ef91d28c); a refusal puts her
                // rung back exactly as it was and fails this recovery as a failed rewind already does — probed.
                let was_cold = snapshot.is_cold();
                if was_cold {
                    let (file, generation) = snapshot.cold_file().ok_or(TurnError::NoneActive)?;
                    let file = file.to_path_buf();
                    match self.engine.bound_mut(turn.id).map(|her| super::rung_cooling::warm(&mut her.parts_mut().blocks, &file, generation, end)) {
                        Some(Ok(blocks)) => snapshot.materialize(blocks), // its file goes with the body: read once
                        Some(Err(refused)) => {
                            continuum_base::probe!(class = "persona.engine.rung_warm_refused", persona = %turn.id.0, expected_end = end as u64, error = ?refused, "a cooled rung could not be read back for her recovery; it stands in its file");
                            self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.put_back(snapshot);
                            return Err(TurnError::RungFileUnreadable);
                        }
                        None => {
                            self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.put_back(snapshot);
                            return Err(TurnError::NoneActive);
                        }
                    }
                }
                let rewound = self.engine.rewind_bound(turn.id, snapshot.blocks().ok_or(TurnError::NoneActive)?);
                if was_cold {
                    // Her ladder holds the file again once the rewind is done (card ef91d28c): a refused re-cooling
                    // leaves this rung warm — one mind's worth of memory until her next thinning, probed never silent.
                    let recool = snapshot.blocks().and_then(|blocks| self.engine.bound_mut(turn.id).map(|her| super::rung_cooling::cool(&her.parts().blocks, blocks, turn.id.0, end)));
                    match recool {
                        Some(Ok(cold)) => snapshot.make_cold(cold),
                        Some(Err(refused)) => {
                            continuum_base::probe!(class = "persona.engine.rung_cooling_refused", persona = %turn.id.0, expected_end = end as u64, error = ?refused, "a rewound rung could not be cooled again; it stays warm in memory until her next thinning");
                        }
                        None => {}
                    }
                }
                self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.put_back(snapshot);
                rewound?;
                end
            }
            None => {
                self.engine.clear_bound(turn.id)?;
                0
            }
        };
        self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.cut(to);
        if let Some((prompt, emitted)) = answered {
            turn.prompt = prompt;
            turn.emitted_before = emitted;
        }
        turn.seam = None; // her stream moved below her seam by this rewind, deliberately
        turn.phase = Phase::Waiting;
        continuum_base::probe!(class = "persona.engine.recovered_turn", persona = %turn.id.0, began = began as u64, rewound_to = to as u64,
            emitted = turn.emitted_before as u64, "a mind the failed step carried resumes from her checkpoint");
        Ok(())
    }
}
