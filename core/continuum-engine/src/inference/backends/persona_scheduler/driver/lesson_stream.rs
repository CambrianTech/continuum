//! Where a lesson learns (IN-PROCESS-LEARNING.md, "The walk cannot touch her live tail").
//!
//! Every lesson learns on a stream of its own, a pool sequence bound beside as a one-off under its
//! seat's id, with her genes and her shadow: her turns are served between its units (`walk`), so her
//! own sequence is never the reply's. Its context is prefilled there, forward only, and what
//! a yielded prefill decoded stays on that stream for the lesson told again. Her sequence and her
//! history are never cut for a lesson: before this a lesson of another context was refused
//! (`WouldCutHerContext`, #6286), which was 7 of every 8 seated corrections on the M5 (2026-12-11).
//!
//! Not yet: her prefix forked into the stream (a hybrid needs a recurrent checkpoint at the fork), so a
//! lesson's stream prefills its whole context once. A stream is not preserved across a stop.

use std::sync::Arc;

use continuum_persona_engine::persona::PersonaId;
use continuum_persona_engine::turn::common_prefix;
use continuum_sage::decide::cases::lane_core::Prefilled;

use super::learning::Unbrought;
use super::{Driver, Tenure};
use crate::inference::backends::persona_scheduler::lesson::Rendered;
use crate::inference::learning::SeatId;

/// What a lesson's context shares with what she holds: `shared` of its `context` tokens are among her `held`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Shared {
    pub(super) shared: usize,
    pub(super) context: usize,
    pub(super) held: usize,
}

/// How many of the tokens a lesson stream holds are kept for `rendered` under `basis`: all of them when
/// they are a prefix of this lesson's context and were computed under these same genes, else none. Rows
/// of another lesson, or of this one under genes she no longer wears, are not her context for it.
fn kept_of(held: &[i32], held_under: &super::basis::Basis, rendered: &Rendered, basis: &super::basis::Basis, context: usize) -> usize {
    let shared = common_prefix(held, &rendered.tokens).min(context);
    if shared == held.len() && held_under == basis {
        shared
    } else {
        0
    }
}

/// What a lesson's context (to the token before her reply) shares with the `held` tokens of her own sequence. Every
/// lesson learns on its seat's stream, so this is only said; it is what a prefix fork would save (the open item in
/// IN-PROCESS-LEARNING.md, "Where a lesson learns today").
pub(super) fn shared_of(held: &[i32], rendered: &Rendered) -> Result<Shared, &'static str> {
    let context = rendered.reply_from.checked_sub(1).ok_or("the lesson has no context before its reply")?;
    Ok(Shared { shared: common_prefix(held, &rendered.tokens).min(context), context, held: held.len() })
}

/// The stream a seat's lessons learn on: one per seat, named by the seat.
pub(super) fn lesson_stream(seat: SeatId) -> PersonaId {
    PersonaId(seat.0)
}

impl Driver<'_, '_> {
    /// Bind `seat`'s lesson stream as the active mind, kept across the turns served between its slices.
    pub(super) fn bind_lesson_stream(&mut self, seat: SeatId) -> Result<PersonaId, super::TurnError> {
        let stream = lesson_stream(seat);
        self.live_one_offs.insert(stream);
        if let Err(unbound) = self.switch_to(stream, Tenure::OneOff) {
            self.end_lesson_stream(seat);
            return Err(unbound);
        }
        Ok(stream)
    }

    /// The seat's lesson stream is done with: it leaves the pool at the next switch, and nothing of it is parked.
    pub(super) fn end_lesson_stream(&mut self, seat: SeatId) {
        let stream = lesson_stream(seat);
        if self.reads_a_head(stream) {
            self.empty_lesson_stream(stream); // it reads its mind's pages until it is emptied, not until it leaves the pool
        }
        self.live_one_offs.remove(&stream);
        self.parked.remove(&stream);
    }

    /// What the active lesson stream holds of `rendered`'s context under `basis`, anything else it held emptied by
    /// its owner first (Astra, 2026-12-11: validate the exact context and the gene version before a yielded stream
    /// resumes): rows of another lesson of the seat, or of this one under genes she no longer wears, are not its
    /// context.
    fn lesson_stream_kept(&mut self, rendered: &Rendered, basis: &super::basis::Basis, last_context: usize) -> Result<usize, Unbrought> {
        let stream = self.engine.active_mut().ok_or("the lesson's stream is not bound")?;
        let (lesson, held) = (stream.id(), stream.parts().tokens.tokens());
        let shared = kept_of(held, &stream.parts().genome, rendered, basis, last_context);
        if shared < held.len() {
            if self.reads_a_head(lesson) {
                self.empty_lesson_stream(lesson);
            } else {
                self.engine.clear_active().map_err(|why| why.to_string())?; // cold: refusal path of a lesson's prefill
                self.record(|stream| stream.tokens.cut(0)).map_err(|why| why.to_string())?; // cold: refusal path of a lesson's prefill
            }
        }
        self.record(|stream| stream.genome = basis.clone()).map_err(|why| why.to_string())?; // cold: once a lesson's visit
        Ok(shared)
    }

    /// Before its context is read: a lived lesson's stream holding nothing of it takes the head of the stream its turn
    /// was lived on, where she keeps one (`driver/lesson_head.rs`). What it took, or why not, is said once here.
    /// Coursework was held by no stream of hers, so it has no head to take.
    pub(super) fn head_for_lesson(&mut self, rendered: &Rendered, basis: &super::basis::Basis) {
        let Some(donor) = rendered.lived_on.as_ref().map(|served| PersonaId(served.stream)) else { return };
        let Some(last_context) = rendered.reply_from.checked_sub(1) else { return };
        let Some(context) = rendered.tokens.get(..last_context) else { return };
        if !matches!(self.lesson_stream_kept(rendered, basis, last_context), Ok(0)) {
            return; // it holds some of its context already (a yielded prefill), or could not be read: nothing to take
        }
        let taken = self.take_her_head(donor, context, basis);
        continuum_base::probe!(class = "learning.lesson.head", donor = %donor.0, context = last_context as u64, taken = ?taken,
            "a lesson's stream began at its mind's kept point, or says why it reads its context itself");
    }

    /// The active lesson stream brought to the lesson's context under `genes` (hers, of `basis`), forward
    /// only: what it already holds of this lesson under these same genes is kept; anything else it holds
    /// (another lesson of the seat, or rows computed under genes she no longer wears) is emptied by its
    /// owner first (Astra, 2026-12-11: validate the exact context and the gene version before a yielded
    /// stream resumes). A turn waiting between two batches ends the slice there, after at least one batch,
    /// with what was prefilled kept on the stream.
    pub(super) fn prefill_lesson_stream(
        &mut self,
        rendered: &Rendered,
        basis: &super::basis::Basis,
        genes: &continuum_persona_llama::Genes,
        go_on: &mut dyn FnMut() -> bool,
        turns_wait: bool,
        rows: std::num::NonZeroU32,
    ) -> Result<(), Unbrought> {
        let last_context = rendered.reply_from.checked_sub(1).ok_or("the lesson has no context before its reply")?;
        let shared = self.lesson_stream_kept(rendered, basis, last_context)?;
        rendered.tokens.get(..last_context).ok_or("the lesson ends before its reply")?;
        let mut pos = shared;
        let started = std::time::Instant::now();
        while pos < last_context {
            // every slice moves the lesson at least one batch, then gives the Core back to a waiting turn
            if pos > shared && (!go_on() || turns_wait) {
                continuum_base::probe!(class = "learning.lesson.yielded", at = pos, of = last_context, from = shared,
                    "a turn waits: the lesson's context prefill yields between batches, what it prefilled kept on its stream");
                self.learning.prefilled(Prefilled { rows: (pos - shared) as u64, remaining: (last_context - pos) as u64, took: started.elapsed() });
                return Err(Unbrought::Yielded);
            }
            let end = slice_end(pos, last_context, self.batch_tokens(), turns_wait.then_some(rows));
            let at = llama::Pos::try_from(pos).map_err(|_| "a lesson longer than a sequence can address".to_string())?; // cold: refusal path of a lesson's prefill
            self.engine
                .submit(continuum_persona_llama::Step { tokens: continuum_persona_llama::Tokens::Span { of: Arc::clone(&rendered.tokens), from: pos, to: end }, from: at, logits_at_end: false, genes: Arc::clone(genes), learns: None })
                .map_err(|why| why.to_string())?; // cold: refusal path of a lesson's prefill
            self.engine.settle().map_err(|why| why.to_string())?; // cold: refusal path of a lesson's prefill
            self.record(|stream| stream.tokens.append(&rendered.tokens[pos..end])).map_err(|why| why.to_string())?; // cold: refusal path of a lesson's prefill
            pos = end;
        }
        if pos > shared {
            self.learning.prefilled(Prefilled { rows: (pos - shared) as u64, remaining: 0, took: started.elapsed() });
        }
        Ok(())
    }
}

/// Where one decode of a lesson's context ends: the engine's batch, within the rows the lane gives a learning
/// job while a turn waits (`cap`; with no turn waiting the batch is whole), never past the context's end.
fn slice_end(pos: usize, last_context: usize, batch: usize, cap: Option<std::num::NonZeroU32>) -> usize {
    let rows = match cap {
        Some(cap) => batch.min(cap.get() as usize),
        None => batch,
    };
    last_context.min(pos.saturating_add(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (the M5, 2026-12-11 04:58-05:13Z): every lesson slice a whole 2,048-row batch, 1,169 to
    // 1,271 ms on the Core, whatever room the waiting turns had. A slice is the lane's rows while a turn waits:
    // one row on a stream it has never priced, never more than the batch or what is left, and whole when idle.
    #[test]
    fn a_lesson_slice_is_the_lanes_rows_while_a_turn_waits() {
        let rows = |n: u32| std::num::NonZeroU32::new(n);
        assert_eq!(slice_end(0, 7_842, 2_048, rows(1)), 1, "cold: one row prices the stream, and is progress");
        assert_eq!(slice_end(1, 7_842, 2_048, rows(1_706)), 1_707);
        assert_eq!(slice_end(0, 7_842, 2_048, rows(u32::MAX)), 2_048, "never more than the engine's batch");
        assert_eq!(slice_end(7_000, 7_842, 2_048, rows(1_706)), 7_842, "never past the lesson's context");
        assert_eq!(slice_end(0, 7_842, 2_048, None), 2_048, "no turn waits: the whole batch");
    }

    // what this catches: what a lesson shares with her sequence misread (the M5, 2026-11-27 04:28Z: Aiko's 226,638
    // held tokens against an academy lesson sharing 1), counted past its context into its reply, or a lesson with
    // no context before its reply taken as one; and a kept lesson stream resumed for rows that are not its context.
    #[test]
    fn a_lesson_says_what_it_shares_with_her_and_keeps_only_its_own_stream_rows() {
        let rendered = |tokens: &[i32], reply_from| Rendered { tokens: tokens.into(), reply_from, lived_on: None };
        let context: Vec<i32> = (0..1_000).collect();
        let act: Vec<i32> = context.iter().copied().chain(5_000..5_200).collect();
        let latest = rendered(&act, context.len());
        assert_eq!(shared_of(&act, &latest), Ok(Shared { shared: 999, context: 999, held: 1_200 }), "never counted into its reply");
        let history: Vec<i32> = (0..226_638).collect();
        let academy = rendered(&std::iter::once(0).chain(900_000..902_836).collect::<Vec<_>>(), 2_537);
        assert_eq!(shared_of(&history, &academy), Ok(Shared { shared: 1, context: 2_536, held: 226_638 }));
        let partial = rendered(&(0..600).chain(8_000..8_300).collect::<Vec<_>>(), 800);
        assert_eq!(shared_of(&act, &partial), Ok(Shared { shared: 600, context: 799, held: 1_200 }));
        assert!(shared_of(&act, &rendered(&[1], 0)).is_err(), "no context before its reply");
        // what this catches (Astra, 2026-12-11): a yielded stream resumed for another lesson of the seat, or
        // for the same lesson after her genes changed, learning against rows that are not its context.
        let basis = |genes: &str| super::super::basis::Basis::resumed(genes.to_string(), Vec::new());
        let partly: Vec<i32> = (0..400).collect();
        assert_eq!(kept_of(&partly, &basis("a@1"), &latest, &basis("a@1"), 999), 400, "the same lesson under the same genes goes on");
        assert_eq!(kept_of(&partly, &basis("a@1"), &latest, &basis("a@2"), 999), 0, "her genes changed since it yielded");
        assert_eq!(kept_of(&partly, &basis("a@1"), &rendered(&(50..1_200).collect::<Vec<_>>(), 1_000), &basis("a@1"), 999), 0, "another lesson of the seat");
        assert_eq!(kept_of(&[], &basis(""), &latest, &basis("a@1"), 999), 0, "a fresh stream");
    }
}
