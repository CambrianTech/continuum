use std::sync::Arc;
use super::super::visual_turn::{Place, VisualTurn};
use super::{turn::Visual, Driver, Phase, Turn, TurnError};
use continuum_persona_engine::pipeline::Identified;
use continuum_persona_llama::SightError;

impl Driver<'_, '_> {
    /// Called by step only after the ordinary switch, prefix replay and
    /// gene selection. Never borrow the projector across a scheduling point.
    pub(super) fn visual_chunk(&mut self, turn: &mut Turn, at: usize) -> Result<(), TurnError> {
        let pending = turn.visual.take().ok_or(SightError::Stale)?;
        let head = turn.prompt.len();
        let mut running = match *pending {
            Visual::Ready(input) => {
                if at != head || self.engine.active_holds()? as usize != head {
                    return Err(SightError::Stale.into());
                }
                let mind = self
                    .engine
                    .active_mut()
                    .ok_or(TurnError::NoneActive)?
                    .mind();
                if mind.persona != turn.id {
                    return Err(SightError::Stale.into());
                }
                VisualTurn::begin(
                    mind,
                    Arc::clone(&turn.genes),
                    input,
                    Place {
                        start: llama::Pos::try_from(head).map_err(|_| TurnError::TooLong)?,
                        held_rows: u32::try_from(head).map_err(|_| TurnError::TooLong)?,
                    },
                )?
            }
            Visual::Running(running) => running,
        };
        let available = self.prefill_grant(0).min(turn.rows.saturating_sub(at));
        let grant = u32::try_from(available)
            .ok()
            .and_then(std::num::NonZeroU32::new)
            .ok_or(SightError::Stale)?;
        let landed = running.advance(&mut self.engine, grant)?;
        if head.checked_add(landed.rows.start as usize) != Some(at) {
            return Err(SightError::Stale.into());
        }
        let end = head
            .checked_add(landed.rows.end as usize)
            .ok_or(TurnError::TooLong)?;
        if end <= at
            || end > turn.rows
            || end - at > grant.get() as usize
            || (end == turn.rows) != landed.completed.is_some()
        {
            return Err(SightError::Stale.into());
        }
        turn.landed_at(end - at, landed.completed.as_ref().map(|(pos, _)| *pos));
        if let Some((span, text)) = landed.settled {
            self.engine
                .active_mut()
                .ok_or(TurnError::NoneActive)?
                .parts_mut()
                .tokens
                .land(&span, text)?;
        }
        self.tell_pager(continuum_persona_llama::kv_pager::KvAct::Grew);
        self.report_footprint(turn.id, turn.tenure());
        if let Some((pos, _)) = landed.completed {
            running.consumed().map_err(SightError::from)?;
            // Projection alone does not establish that the active sequence consumed the rows.
            // Every successful visit went through the tier's wear() on that sequence.
            continuum_base::probe!(class = "persona.visual.consumed", request = %turn.req.request,
                persona = %turn.id.0, owner = ?turn.req.stream.resident().map(|stream| stream.owner()),
                applied_genes = turn.genes.len() as u64, rows = (end - head) as u64,
                "the visual walk completed on the active sequence");
            let token = self.engine.tier().sample(&mut turn.req.sampler, -1)?;
            turn.phase = Phase::Decoding {
                token,
                pos,
                generated: turn.emitted_before,
            };
        } else {
            turn.visual = Some(Box::new(Visual::Running(running)));
            turn.phase = Phase::Prefilling { pos: end };
        }
        Ok(())
    }
}
