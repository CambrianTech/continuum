//! One engine step for every bound mind mid-generation (THE-LANE-ON-SAGE.md, open question 1; the engine's
//! `submit_batch`, e411ea9c48): each her own token at her own position on her own stream under her own genes, decoded
//! together so the model's weights are read once for all of them, then each sampled from her own row with her own
//! sampler. Measured on the M5 (Qwen3.6-35B-A3B, 8k each, 2026-11-28): one mind 66.6 tok/s, four in one step 139.0.

use super::step::{Before, Kind, Moved};
use super::*;

/// One member's outcome: the turn at `index` advanced, ended, or was refused.
pub(super) type Stepped = (usize, Result<Advanced, TurnError>);

impl Driver<'_, '_> {
    /// The oldest turn of each bound mind that is mid-generation, in turn order, at most one engine batch of them: the
    /// members of a batch step.
    pub(super) fn bound_decoding(&self, turns: &[Turn]) -> Vec<usize> {
        let mut seen = HashSet::new();
        turns
            .iter()
            .enumerate()
            .filter(|(_, turn)| seen.insert(turn.id))
            .filter(|(_, turn)| matches!(turn.phase, Phase::Decoding { .. }) && self.is_bound(turn.id))
            .map(|(index, _)| index)
            .take(self.batch.get())
            .collect()
    }

    /// Decode one token for each of `members` in one engine step. Every member's outcome is returned: a turn that ends
    /// at its token (end of generation, a stop, her cap) ends without decoding, and a refused step refuses each member
    /// it carried.
    pub(super) fn decode_batch(&mut self, turns: &mut [Turn], members: &[usize]) -> Vec<Stepped> {
        let stepping = Instant::now();
        let mut outcomes: Vec<Stepped> = Vec::with_capacity(members.len());
        // (index, position, generated, token) of each member whose token is decoded, in the engine's caller order
        let mut going: Vec<(usize, Pos, usize, i32)> = Vec::with_capacity(members.len());
        let mut steps: Vec<(PersonaId, Step)> = Vec::with_capacity(members.len());
        for &index in members {
            let turn = &mut turns[index];
            if turn.req.response_tx.is_closed() {
                outcomes.push((index, Err(TurnError::CallerReleased)));
                continue;
            }
            let (token, pos, generated) = match turn.phase {
                Phase::Decoding { token, pos, generated } => (token, pos, generated),
                Phase::Waiting | Phase::Prefilling { .. } => {
                    outcomes.push((index, Err(TurnError::NothingDecoded)));
                    continue;
                }
            };
            match self.before_decode(turn, token, pos, generated) {
                Before::Ends(advanced) => outcomes.push((index, Ok(advanced))),
                Before::Goes(generated) => {
                    steps.push((turn.id, Step { tokens: Tokens::One(token), from: pos, logits_at_end: true, genes: Arc::clone(&turn.genes), learns: None }));
                    going.push((index, pos, generated, token));
                }
            }
        }
        if !going.is_empty() {
            let work: Vec<(PersonaId, &Step)> = steps.iter().map(|(id, step)| (*id, step)).collect();
            match self.engine.submit_batch(&work) {
                Err(refused) => outcomes.extend(going.iter().map(|&(index, ..)| (index, Err(TurnError::Decode(refused.clone()))))),
                Ok(()) => match self.engine.settle() {
                    Err(refused) => outcomes.extend(going.iter().map(|&(index, ..)| (index, Err(TurnError::Tier(refused.clone()))))),
                    Ok(()) => {
                        for (row, &(index, pos, generated, token)) in going.iter().enumerate() {
                            outcomes.push((index, self.finish_member(&mut turns[index], row, pos, generated, token)));
                        }
                    }
                },
            }
        }
        let took = stepping.elapsed();
        for (index, outcome) in &outcomes {
            let turn = &mut turns[*index];
            turn.spent.gpu += took;
            let at = match turn.phase {
                Phase::Decoding { pos, .. } => usize::from(pos),
                Phase::Waiting | Phase::Prefilling { .. } => 0,
            };
            self.account(turn, outcome, Kind { moved: Moved::Decode, at, switched: false }, stepping);
        }
        outcomes
    }

    /// Once the batch landed: her token is hers, and her next is sampled from her own row of the step's output.
    fn finish_member(&mut self, turn: &mut Turn, row: usize, pos: Pos, generated: usize, token: i32) -> Result<Advanced, TurnError> {
        self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.push(token);
        let row = i32::try_from(row).map_err(|_| TurnError::TooLong)?;
        let sampling = Instant::now();
        let next = self.engine.tier().sample(&mut turn.req.sampler, row)?;
        turn.spent.sample += sampling.elapsed();
        turn.phase = Phase::Decoding { token: next, pos: pos.advanced(1).map_err(|_| TurnError::TooLong)?, generated };
        Ok(Advanced::Continues)
    }
}
