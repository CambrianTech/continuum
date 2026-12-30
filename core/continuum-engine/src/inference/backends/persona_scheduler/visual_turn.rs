use super::visual_input::{VisualCursor, VisualInput};
use continuum_persona_engine::{
    engine::PersonaEngine,
    persona::{Carries, MindId},
    pipeline::Identified,
};
use continuum_persona_llama::{Blocks, Genes, SightError, SightStep, UnifiedTier, ViewInput};
use llama::{FrameCost, MediaError, Pos, VisualSpan};

/// Owned by the ordinary turn. No second queue, device fence or sampler.
pub struct VisualTurn {
    mind: MindId,
    input: Option<ViewInput>,
    history: VisualCursor,
}

/// Where a view goes in: its first position, and the rows her stream physically holds before it.
#[derive(Clone, Copy)]
pub struct Place {
    pub start: Pos,
    pub held_rows: u32,
}

pub struct Landed<'a> {
    pub rows: std::ops::Range<u32>,
    pub settled: Option<(VisualSpan, &'a [i32])>,
    pub completed: Option<(Pos, FrameCost)>,
}

impl VisualTurn {
    pub(super) fn plan(&self) -> &super::visual_input::VisualPlan { self.history.plan() }

    pub(super) fn consumed(&self) -> Result<(), MediaError> {
        self.history.consumed()
    }

    pub fn begin(
        mind: MindId,
        genes: Genes,
        prepared: VisualInput<llama::ProjectedVisual>,
        at: Place,
    ) -> Result<Self, SightError> {
        let Place { start, held_rows } = at;
        let (input, history) = prepared.bind(start)?;
        Ok(Self {
            mind,
            input: Some(ViewInput::Begin {
                genes,
                input,
                held_rows,
            }),
            history,
        })
    }

    /// Advance one chunk. A rejected step leaves no transferable continuation.
    /// The caller rewinds the failed turn through its checkpoint owner.
    pub fn advance<U: Identified + Carries<Blocks>>(
        &mut self,
        engine: &mut PersonaEngine<U, UnifiedTier<'_, '_>>,
        grant: std::num::NonZeroU32,
    ) -> Result<Landed<'_>, SightError> {
        self.history.validate()?;
        let input = self.input.take().ok_or(SightError::Stale)?;
        if engine.active_mut().map(|unit| unit.mind()) != Some(self.mind) {
            return Err(SightError::Stale);
        }
        let (rows, step) = engine.perceive((input, grant))?;
        engine.settle()?;
        self.history.validate()?;
        let (span, completed) = match step {
            SightStep::Partial(cursor) => {
                self.input = Some(ViewInput::Continue(cursor));
                return Ok(Landed {
                    rows,
                    settled: None,
                    completed: None,
                });
            }
            SightStep::Yield(cursor, span) => {
                self.input = Some(ViewInput::Continue(cursor));
                (span, None)
            }
            SightStep::Complete { span, next, cost } => {
                if next != span.positions.end || cost.total_rows.get() != span.rows.end {
                    return Err(MediaError::SpanMismatch.into());
                }
                (span, Some((next, cost)))
            }
        };
        if rows.end != span.rows.end || rows.start < span.rows.start {
            return Err(MediaError::InvalidRows.into());
        }
        let text = self.history.accept(&span, completed.is_some())?;
        Ok(Landed {
            rows,
            settled: Some((span, text)),
            completed,
        })
    }
}
