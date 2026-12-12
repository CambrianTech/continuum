//! A lesson's room: what one distillation may spend, sized from the mind's measured distillation
//! need, and what it wrote, recorded back into that need (card cec2c526). Sized as her act instead,
//! every lesson on the M5 was cut or empty: 124 dream passes in 70 min with nothing published.

use super::*;
use crate::cognition::working_set::{distillations, global, EmissionStop, OutputNeed, ResponseEmission};

/// Whose measurement sized a lesson's room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RoomSource {
    /// Her own landed and cut distillations (`working_set::distillations`).
    Distillations,
    /// Before her first measured distillation: her act need, the one measurement of how she
    /// thinks, with this activity's own cuts raising its think (`need_over`). Its answer room is a
    /// tool call's, so the first lesson may cut; that cut is measured and raises the room.
    Acts,
}

/// What one distillation may spend: her think and the lesson's answer together, because the engine
/// counts the think inside `max_tokens` (the M5, 2026-11-29: tokens_out=150 text_len=2 at a 150 cap).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LessonRoom {
    pub max_tokens: u32,
    pub think: u32,
    pub source: RoomSource,
}

impl LessonRoom {
    fn of(need: OutputNeed, source: RoomSource) -> Self {
        let think = need.reasoning_at_least.map_or(need.reasoning, |at_least| at_least.max(need.reasoning));
        Self { max_tokens: need.act_room(), think, source }
    }

    /// Her lesson's room from her measured distillation need, or before her first, from her act
    /// need ([`RoomSource::Acts`]). Unmeasured (no act of hers has landed since boot either) is typed
    /// and defers the pass: the cluster stays for a later dream, never a guessed bound (Fable on #5811).
    pub(super) fn for_mind(persona_id: Option<Uuid>) -> Result<Self, DistillError> {
        let measured = persona_id.and_then(|persona| {
            let lessons = distillations();
            lessons.need_of(persona).map(|need| Self::of(need, RoomSource::Distillations)).or_else(|| {
                global().need_of(persona).map(|acts| Self::of(lessons.need_over(persona, acts), RoomSource::Acts))
            })
        });
        let Some(room) = measured else {
            continuum_base::probe!(class = "dream.distill.unmeasured", persona = ?persona_id,
                "no measured act need yet: the distillation waits for her first act, its cluster kept");
            return Err(DistillError::Unmeasured);
        };
        continuum_base::probe!(class = "dream.distill.room", persona = ?persona_id, max_tokens = room.max_tokens,
            think = room.think, source = ?room.source, "a distillation sized from its measured need");
        Ok(room)
    }

    /// Record what one distillation in this room wrote into her distillation need, and return how it
    /// stopped. A cap stop whose lesson still read whole (`lesson_complete`) is not a cut: the lesson
    /// was all she needed to write (Cormac on cec2c526). `None` when the mind is unknown or nothing
    /// was emitted (a distillation that never generated moves nothing).
    pub(super) fn record(
        self,
        persona_id: Option<Uuid>,
        response: &crate::ai::types::TextGenerationResponse,
        lesson_complete: bool,
    ) -> Option<EmissionStop> {
        let persona = persona_id?;
        let read = ResponseEmission::of(response, Some(self.think), self.max_tokens);
        let stop = if lesson_complete { EmissionStop::Landed } else { read.stop };
        distillations().record_emission(
            persona,
            crate::cognition::working_set::MeasuredEmission::new(response.usage.output_tokens, read.reasoning_tokens, stop),
            continuum_base::time::EpochMs::now().millis(),
        )?;
        Some(stop)
    }

    /// The room to retry a lesson cut inside its answer in, or `None` to leave the cluster for a
    /// later dream. Bounded by the room a request can actually get, whose one owner is the engine:
    /// a lesson that never closes cuts every time and its measured room doubles, so a retry is worth
    /// it only while the room grows AND the last attempt was `granted` the room it asked for.
    /// Granted less (the engine clamps to her window less the prompt), a larger request writes no
    /// more (Cormac on #6323).
    pub(super) fn after_cut(self, persona_id: Option<Uuid>, granted: u32) -> Result<Option<Self>, DistillError> {
        let next = Self::for_mind(persona_id)?;
        let retried = next.max_tokens > self.max_tokens && granted >= self.max_tokens;
        continuum_base::probe!(class = "dream.distill.cut", persona = ?persona_id, max_tokens = self.max_tokens,
            granted, next_max_tokens = next.max_tokens, retried,
            "a lesson cut in its answer: retried in this dream while the granted room grows");
        Ok(retried.then_some(next))
    }
}
