//! Where a lesson learns (IN-PROCESS-LEARNING.md, "The walk cannot touch her live tail").
//!
//! A lesson whose whole context she holds learns on her own sequence: her cache, nothing prefilled.
//! Every other lesson learns on a stream of its own, a pool sequence bound beside as a one-off under
//! its seat's id, with her genes and her shadow. Its context is prefilled there, forward only, and what
//! a yielded prefill decoded stays on that stream for the lesson told again. Her sequence and her
//! history are never cut for a lesson: before this a lesson of another context was refused
//! (`WouldCutHerContext`, #6286), which was 7 of every 8 seated corrections on the M5 (2026-12-11).
//!
//! Not yet: her prefix forked into the stream (a hybrid needs a recurrent checkpoint at the fork), so a
//! lesson's stream prefills its whole context once. A stream is not preserved across a stop.

use std::sync::Arc;

use continuum_persona_engine::persona::PersonaId;
use continuum_persona_engine::turn::common_prefix;

use super::learning::Unbrought;
use super::Driver;
use crate::inference::backends::persona_scheduler::lesson::Rendered;
use crate::inference::learning::SeatId;

/// Where a lesson's rows run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    /// On her own sequence: she holds the lesson's whole context.
    HerCache,
    /// On the lesson's own stream: `shared` of its `context` tokens are among the `held` she holds.
    ItsOwnStream { shared: usize, context: usize, held: usize },
}

/// The place of a lesson for a mind holding `held`: her cache only when it holds the lesson's context
/// whole (to the token before her reply), never a partial prefix, which would cut what she holds past it.
pub(super) fn place_of(held: &[i32], rendered: &Rendered) -> Result<Place, &'static str> {
    let context = rendered.reply_from.checked_sub(1).ok_or("the lesson has no context before its reply")?;
    let shared = common_prefix(held, &rendered.tokens).min(context);
    Ok(if shared == context { Place::HerCache } else { Place::ItsOwnStream { shared, context, held: held.len() } })
}

/// The stream a seat's lessons learn on when not on her cache: one per seat, named by the seat.
pub(super) fn lesson_stream(seat: SeatId) -> PersonaId {
    PersonaId(seat.0)
}

impl Driver<'_, '_> {
    /// Bind `seat`'s lesson stream as the active mind, kept across the turns served between its slices.
    pub(super) fn bind_lesson_stream(&mut self, seat: SeatId) -> Result<PersonaId, super::TurnError> {
        let stream = lesson_stream(seat);
        self.live_one_offs.insert(stream);
        if let Err(unbound) = self.switch_to(stream, true) {
            self.end_lesson_stream(seat);
            return Err(unbound);
        }
        Ok(stream)
    }

    /// The seat's lesson stream is done with: it leaves the pool at the next switch, and nothing of it is parked.
    pub(super) fn end_lesson_stream(&mut self, seat: SeatId) {
        let stream = lesson_stream(seat);
        self.live_one_offs.remove(&stream);
        self.parked.remove(&stream);
    }

    /// The active lesson stream brought to the lesson's context under `genes` (hers), forward only: what it
    /// already holds of this lesson is kept, anything else it holds (another lesson of the seat) is emptied
    /// by its owner first. A turn waiting between two batches ends the slice there, after at least one
    /// batch, with what was prefilled kept on the stream.
    pub(super) fn prefill_lesson_stream(
        &mut self,
        rendered: &Rendered,
        genes: &continuum_persona_llama::Genes,
        go_on: &mut dyn FnMut() -> bool,
        turns_wait: bool,
    ) -> Result<(), Unbrought> {
        let last_context = rendered.reply_from.checked_sub(1).ok_or("the lesson has no context before its reply")?;
        let stream = self.engine.active_mut().ok_or("the lesson's stream is not bound")?;
        let held = stream.parts().tokens.tokens();
        let mut shared = common_prefix(held, &rendered.tokens).min(last_context);
        if shared < held.len() {
            self.engine.clear_active().map_err(|why| why.to_string())?;
            self.record(|stream| stream.tokens.cut(0)).map_err(|why| why.to_string())?;
            shared = 0;
        }
        let context: Arc<[i32]> = Arc::from(rendered.tokens.get(..last_context).ok_or("the lesson ends before its reply")?);
        let mut pos = shared;
        while pos < last_context {
            // every slice moves the lesson at least one batch, then gives the Core back to a waiting turn
            if pos > shared && (!go_on() || turns_wait) {
                continuum_base::probe!(class = "learning.lesson.yielded", at = pos, of = last_context, from = shared,
                    "a turn waits: the lesson's context prefill yields between batches, what it prefilled kept on its stream");
                return Err(Unbrought::Yielded);
            }
            let end = last_context.min(pos + self.batch.get());
            let at = llama::Pos::try_from(pos).map_err(|_| "a lesson longer than a sequence can address".to_string())?;
            self.engine
                .submit(continuum_persona_llama::Step { tokens: continuum_persona_llama::Tokens::Span { of: Arc::clone(&context), from: pos, to: end }, from: at, logits_at_end: false, genes: Arc::clone(genes), learns: None })
                .map_err(|why| why.to_string())?;
            self.engine.settle().map_err(|why| why.to_string())?;
            self.record(|stream| stream.tokens.append(&context[pos..end])).map_err(|why| why.to_string())?;
            pos = end;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a lesson of another context learned on her sequence (the M5, 2026-11-27 04:28Z:
    // Aiko's 226,638 held tokens cut for an academy lesson sharing 1), a lesson of a partial prefix cutting
    // what she holds past it, and her own latest act sent to a stream and prefilled again.
    #[test]
    fn a_lesson_learns_on_her_cache_only_when_she_holds_its_whole_context() {
        let context: Vec<i32> = (0..1_000).collect();
        let act: Vec<i32> = context.iter().copied().chain(5_000..5_200).collect();
        let latest = Rendered { tokens: act.clone(), reply_from: context.len() };
        assert_eq!(place_of(&act, &latest), Ok(Place::HerCache), "her latest act, context and reply held");
        assert_eq!(place_of(&context, &latest), Ok(Place::HerCache), "her context held, her reply not yet");
        let newer: Vec<i32> = act.iter().copied().chain(7_000..7_400).collect();
        assert_eq!(place_of(&newer, &latest), Ok(Place::HerCache), "a newer act of hers past it");
        let history: Vec<i32> = (0..226_638).collect();
        let academy = Rendered { tokens: std::iter::once(0).chain(900_000..902_836).collect(), reply_from: 2_537 };
        assert_eq!(place_of(&history, &academy), Ok(Place::ItsOwnStream { shared: 1, context: 2_536, held: 226_638 }));
        let partial = Rendered { tokens: (0..600).chain(8_000..8_300).collect(), reply_from: 800 };
        assert_eq!(place_of(&act, &partial), Ok(Place::ItsOwnStream { shared: 600, context: 799, held: 1_200 }), "a partial prefix never cuts her");
        assert!(place_of(&act, &Rendered { tokens: vec![1], reply_from: 0 }).is_err(), "no context before its reply");
    }
}
