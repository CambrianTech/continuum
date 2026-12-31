//! One engine step for every bound mind mid-generation (THE-LANE-ON-SAGE.md, open question 1; the engine's
//! `submit_batch`, e411ea9c48): each her own token at her own position on her own stream under her own genes, decoded
//! together so the model's weights are read once for all of them, then each sampled from her own row with her own
//! sampler. Measured on the M5 (Qwen3.6-35B-A3B, 8k each, 2026-11-28): one mind 66.6 tok/s, four in one step 139.0.
//! A prefilling mind's chunk leads the same step (`prefill_beside`), so her prefill never stalls the minds decoding.

use super::step::{Before, Chunk, Kind, Moved};
use super::*;

/// One member's outcome: the turn at `index` advanced, ended, or was refused.
pub(super) type Stepped = (usize, Result<Advanced, TurnError>);

impl<'d, 'e> Driver<'d, 'e> {
    /// The oldest turn of each bound mind that is mid-generation, in turn order: who may ride a step.
    pub(super) fn bound_decoding<'a>(&'a self, turns: &'a [Turn]) -> impl Iterator<Item = usize> + use<'a, 'd, 'e> {
        let mut seen = HashSet::new();
        turns
            .iter()
            .enumerate()
            .filter(move |(_, turn)| seen.insert(turn.id))
            .filter(move |(_, turn)| matches!(turn.phase, Phase::Decoding { .. }) && self.is_bound(turn.id))
            .map(|(index, _)| index)
    }

    /// The members of the decode step the lane picked `picked` (a turn mid-generation) for: she leads, the other bound
    /// minds mid-generation follow in turn order, at most the minds a step carries. `None` when she is not bound: the
    /// step that serves her binds her first (`step`), never a batch of the others in her place.
    pub(super) fn decode_members(&self, turns: &[Turn], picked: usize) -> Option<Vec<usize>> {
        led_by(picked, self.is_bound(turns[picked].id), self.bound_decoding(turns), self.step_minds)
    }

    /// Decode one token for each of `members` in one engine step. Every member's outcome is returned: a turn that ends
    /// at its token (end of generation, a stop, her cap) ends without decoding, and a refused step refuses each member
    /// it carried.
    pub(super) fn decode_batch(&mut self, turns: &mut [Turn], members: &[usize]) -> Vec<Stepped> {
        self.batch_step(turns, None, members)
    }

    /// The prefilling turn at `lead`, the active mind, takes her next chunk, and every bound mind mid-generation rides
    /// the same step with her one token (Sarathi's piggyback): the weights are read once for her chunk and their rows,
    /// so a prefill no longer stalls every decoding mind behind it. A chunk that samples (her prompt's last) or learns
    /// goes alone: its row and its lesson are hers only. The lead's outcome is among those returned.
    pub(super) fn prefill_beside(&mut self, turns: &mut [Turn], lead: usize, pos: usize) -> Vec<Stepped> {
        turns[lead].entering(false);
        // the lead is one of the minds the step carries: her riders are the rest
        let riders: Vec<usize> = self.bound_decoding(turns).filter(|&index| index != lead).take(self.step_minds.get() as usize - 1).collect();
        let chunk = match self.plan_chunk(&turns[lead], pos, riders.len()) {
            Ok(chunk) => chunk,
            Err(refused) => return vec![(lead, Err(refused))],
        };
        if chunk.last || chunk.learns.is_some() || riders.is_empty() {
            return vec![(lead, self.step_chunk(&mut turns[lead], chunk))];
        }
        self.batch_step(turns, Some((lead, chunk)), &riders)
    }

    /// One engine step: the lead's chunk first, when there is one, then one token for each of `members`.
    fn batch_step(&mut self, turns: &mut [Turn], lead: Option<(usize, Chunk)>, members: &[usize]) -> Vec<Stepped> {
        let stepping = Instant::now();
        let mut outcomes: Vec<Stepped> = Vec::with_capacity(members.len() + 1);
        // (index, position, generated, token) of each member whose token is decoded, in the engine's caller order
        let mut going: Vec<(usize, Pos, usize, i32)> = Vec::with_capacity(members.len());
        let mut steps: Vec<(PersonaId, Step)> = Vec::with_capacity(members.len() + 1);
        // the lead's chunk is the caller's first tokens; a member's one token is read back after them
        let lead = lead.and_then(|(index, chunk)| {
            let turn = &mut turns[index];
            if turn.req.response_tx.is_closed() {
                outcomes.push((index, Err(TurnError::CallerReleased)));
                return None;
            }
            turn.spent.longest_gap = turn.spent.longest_gap.max(turn.ready_since.elapsed());
            steps.push((turn.id, Step { tokens: Tokens::Span { of: Arc::clone(&turn.prompt), from: chunk.pos, to: chunk.end }, from: chunk.from, logits_at_end: false, genes: Arc::clone(&turn.genes), learns: None }));
            Some((index, chunk))
        });
        let lead_rows = match lead.as_ref() {
            Some((_, chunk)) => chunk.end - chunk.pos,
            None => 0, // no prefilling mind leads this step
        };
        for &index in members {
            let turn = &mut turns[index];
            turn.entering(false);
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
        if !steps.is_empty() {
            let work: Vec<(PersonaId, &Step)> = steps.iter().map(|(id, step)| (*id, step)).collect();
            let carried = lead.iter().map(|(index, _)| *index).chain(going.iter().map(|&(index, ..)| index));
            match self.engine.submit_batch(&work) {
                Err(refused) => outcomes.extend(carried.map(|index| (index, Err(TurnError::Decode(refused.clone()))))), // cold: a refused batch, one copy of why per carried mind
                Ok(()) => match {
                                self.engine.settle()
                } {
                    Err(refused) => outcomes.extend(carried.map(|index| (index, Err(TurnError::Tier(refused.clone()))))), // cold: a refused tier settle, one copy of why per carried mind
                    Ok(()) => {
                        let took = stepping.elapsed();
                        if let Some((index, chunk)) = &lead {
                            turns[*index].landed_rows(chunk.end - chunk.pos);
                            let landed = self.chunk_landed(&mut turns[*index], chunk.pos, chunk.end, chunk.labelled, took);
                            outcomes.push((*index, landed.map(|()| Advanced::Continues)));
                        }
                        for (k, &(index, pos, generated, token)) in going.iter().enumerate() {
                            outcomes.push((index, self.finish_member(&mut turns[index], lead_rows + k, pos, generated, token)));
                        }
                    }
                },
            }
        }
        let took = stepping.elapsed();
        for (index, outcome) in &outcomes {
            let turn = &mut turns[*index];
            let kind = match &lead {
                Some((at, chunk)) if at == index => Kind { moved: Moved::Prefill { from: chunk.pos }, at: chunk.pos, switched: false },
                _ => {
                    // A waiting turn rejected before entry has no physical step to charge.
                    let Some(member) = turn.spent.service.as_ref() else { continue };
                    let at = member.at as usize;
                    turn.spent.gpu += took;
                    Kind { moved: Moved::Decode, at, switched: false }
                }
            };
            self.account(turn, outcome, kind, stepping);
        }
        outcomes
    }

    /// Once the batch landed: her token is hers, and her next is sampled from her own row of the step's output.
    fn finish_member(&mut self, turn: &mut Turn, row: usize, pos: Pos, generated: usize, token: i32) -> Result<Advanced, TurnError> {
        turn.landed_rows(1);
        self.engine.bound_mut(turn.id).ok_or(TurnError::NoneActive)?.parts_mut().tokens.push(token);
        let row = i32::try_from(row).map_err(|_| TurnError::TooLong)?;
        let sampling = Instant::now();
        let next = self.engine.tier().sample(&mut turn.req.sampler, row)?;
        turn.spent.sample += sampling.elapsed();
        turn.phase = Phase::Decoding { token: next, pos: pos.advanced(1).map_err(|_| TurnError::TooLong)?, generated };
        Ok(Advanced::Continues)
    }
}

/// A decode step led by `picked`: she first, then `riders` (bound minds mid-generation, in turn order) other than her,
/// `cap` minds in all. `None` when she is not bound, so the lane's pick is never decoded around.
fn led_by(picked: usize, picked_bound: bool, riders: impl IntoIterator<Item = usize>, cap: std::num::NonZeroU32) -> Option<Vec<usize>> {
    if !picked_bound {
        return None;
    }
    let others = riders.into_iter().filter(|&index| index != picked).take(cap.get() as usize - 1); // u32 to usize: lossless on every target this runs on
    Some(std::iter::once(picked).chain(others).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cap(minds: u32) -> std::num::NonZeroU32 {
        std::num::NonZeroU32::new(minds).expect("test: a nonzero cap") // expect: the test's own precondition
    }

    // what this catches (the M5 704d69232b, 06:59-07:02Z; Codex's lane window 965): the lane switched to 8044b75b
    // 3,030 times, but she was mid-generation and unbound, and the step decoded the bound pair in her place, so she
    // waited 189,774 ms. A pick that is not bound is no batch: she is stepped (bound) herself.
    #[test]
    fn an_unbound_pick_is_never_decoded_around() {
        assert_eq!(led_by(3, false, vec![0, 1], cap(5)), None);
    }

    // what this catches: a bound pick beyond the cap in turn order was cut by take(cap) and the earlier minds ran
    // without her. She leads; the others keep their turn order behind her up to the cap.
    #[test]
    fn a_bound_pick_leads_and_the_others_keep_their_order_up_to_the_cap() {
        assert_eq!(led_by(4, true, vec![0, 1, 2, 4], cap(3)), Some(vec![4, 0, 1]));
        assert_eq!(led_by(1, true, vec![0, 1, 2], cap(5)), Some(vec![1, 0, 2]));
        // a cap of one: she alone, the step the lane asked for
        assert_eq!(led_by(2, true, vec![0, 1, 2], cap(1)), Some(vec![2]));
    }
}
