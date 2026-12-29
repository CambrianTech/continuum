//! One engine step for several bound minds at once (THE-LANE-ON-SAGE.md, open question 1, answered): each mind's
//! tokens at her own positions on the stream she is bound to, decoded together, so the model's weights are read
//! once for all of them. Measured on the M5 (Qwen3.6-35B-A3B, 8k each, 2026-11-28 04:37Z, llama-batched-bench): one
//! mind 66.6 tok/s, four in one step 139.0. A single mind's step is a batch of one: there is one decode path.
//!
//! Each mind wears her own genes on her own rows (fork #172, `genes.rs`), so the minds of one step need not share
//! them. Her rows go to the engine in her sequence's order: the engine fills a compute with ascending sequence ids,
//! so a step out of that order splits into several. Which streams the sequences are on does not matter where K/V is
//! paged: the engine reads them through its step view. The caller's token indices are kept: `logits_ith` maps them.

use std::cell::Cell;
use std::rc::Rc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{Execute, Native, TierRefusal};
use llama::{Label, LabelledRow, Pos};

use super::{refused, stream_at, Decoded, InFlight, Step, UnifiedTier, TIER};

/// A step's rows in the engine's order, kept across steps so a step allocates nothing.
#[derive(Default)]
pub(super) struct RowOrder {
    /// The steps, by their streams' order.
    by_stream: Vec<usize>,
    /// Where each step's tokens start in the caller's order.
    caller_from: Vec<usize>,
    /// The engine's batch index of each of the caller's tokens.
    engine_row: Vec<i32>,
}

impl RowOrder {
    pub(super) fn native_order(&mut self) { self.engine_row.clear(); }
    /// The engine's batch index of the caller's token `i` (negative counts from the end, as the engine's does).
    pub(super) fn engine_index(&self, i: i32) -> i32 {
        usize::try_from(i).ok().and_then(|at| self.engine_row.get(at).copied()).unwrap_or(i) // unwrap_or: a negative index is the engine's own
    }
}

impl UnifiedTier<'_, '_> {
    /// Decode `steps` in one engine step: each her tokens from her `from` on the stream she is bound to, under her
    /// own genes. The caller's token `i` (its steps' tokens in the order given) is read back with `logits_ith(i)`.
    /// Refused, decoding nothing, when a mind is not bound, a step is empty, or together they are longer than the
    /// engine's batch.
    pub(super) fn decode_steps(&mut self, steps: &[(MindId, &Step)]) -> Result<Decoded, TierRefusal> {
        let Some(&(first, lead)) = steps.first() else { return Ok(self.landed_now()) };
        // A step at `from` replaces whatever she held from there (a re-decoded last token, a restart at 0, a
        // failed turn's partial tail), so her stream never holds two tokens at one position.
        let mut total = 0usize;
        for &(mind, step) in steps {
            let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
            self.check_boundary(mind, stream)?;
            if step.tokens.as_slice().is_empty() {
                return Err(refused(mind, "an empty step"));
            }
            total = total.saturating_add(step.tokens.as_slice().len());
            if let Some(held) = self.ctx.memory_seq_pos_max(stream.seq()).filter(|held| *held >= step.from) {
                self.settle()?;
                if !self.ctx.memory_seq_truncate(stream.seq(), step.from) {
                    // which positions, so the caller that asked for an uncuttable cut is found from the probe alone
                    continuum_base::probe!(class = "persona.tier.cut_refused", persona = %mind.persona.0, from = step.from.get(), held_through = held.get(),
                        tokens = step.tokens.as_slice().len() as u64, "a step asked to replace positions the engine cannot drop (a recurrent layer cuts only at its end)");
                    return Err(refused(mind, "the engine could not drop her positions"));
                }
            }
            self.wear(mind, stream, &step.genes)?;
            self.stepped(stream);
        }
        if u32::try_from(total).map_or(true, |total| total > self.ctx.n_batch()) {
            return Err(refused(first, "a step longer than the engine's batch"));
        }
        let lesson = self.lesson_of(steps)?;
        self.order_rows(steps);
        // one batch, sized to the engine's and refilled each step: never allocated per step
        self.batch.clear();
        let mut row = 0i32; // the engine's batch index of the next token pushed; the total fits the batch (checked above)
        let mut labelled = 0u32; // her lesson's rows in this step
        for &at in &self.order.by_stream {
            let (mind, step) = steps[at];
            let seq = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?.seq();
            let tokens = step.tokens.as_slice();
            let last = tokens.len() - 1; // checked non-empty above
            // her newest rows learn: the sampled row serves only, so the labelled ones end before it
            let learnable_end = if step.logits_at_end { last } else { tokens.len() };
            let learns_from = match &step.learns {
                Some(learns) => learnable_end.saturating_sub(learns.newest.get() as usize), // u32 to usize: lossless
                None => learnable_end, // no row of hers learns
            };
            for (i, &token) in tokens.iter().enumerate() {
                let pos = step.from.advanced(i).map_err(|_| refused(mind, "a step past what a sequence can address"))?;
                self.order.engine_row[self.order.caller_from[at] + i] = row;
                let wants_logits = step.logits_at_end && i == last;
                match (&step.learns, step.tokens.next_after(i)) {
                    // a row whose logits she samples serves only: its output is hers, not a loss's
                    (Some(learns), Label::Target(next)) if !wants_logits && i >= learns_from => {
                        self.batch.push_labelled(LabelledRow { token, pos, seq, label: Label::Target(next), weight: learns.weight });
                        labelled += 1;
                    }
                    _ => self.batch.push(token, pos, &[seq], wants_logits),
                }
                row += 1;
            }
        }
        let lesson = match (lesson, std::num::NonZeroU32::new(labelled)) {
            (Some((mind, _)), Some(rows)) => {
                self.open_lesson(mind, rows)?;
                Some(mind)
            }
            _ => None,
        };
        // the first two steps after a bind are timed, alone: what a switch costs, and the plain step beside it
        let after_bind = match (steps, self.after_bind) {
            ([(mind, _)], Some((bound, nth))) if *mind == bound && nth < 2 => {
                self.after_bind = Some((bound, nth + 1));
                Some(nth)
            }
            _ => None,
        };
        // a watched engine also times its steady steps, a few at each width (`sampling`): a node whose minds stay
        // bound takes no bind for minutes, and a step several minds share is never one of the two after a bind
        let watched = self.observe.latest().map(|switch| *switch.value);
        let steady = self.sampling.times(watched.is_some_and(continuum_sage::component::Observe::timing), steps.len());
        let timing = (after_bind.is_some() || steady).then(|| (after_bind, total, lead.from.get(), self.ctx.graphs_reused()));
        let profiled = timing.is_some() && watched == Some(continuum_sage::component::Observe::Kernels);
        if profiled {
            self.ctx.profile_next_graph(); // observed at Kernels: this timed step runs per op (UNIFIED-PAGING, the first step after a bind)
        }
        self.shared_steps += u64::from(steps.len() > 1);
        let submitted = std::time::Instant::now();
        let decoded = self.ctx.decode(&self.batch);
        let submit = submitted.elapsed();
        let timed = timing.map(|(nth_after_bind, tokens, from, reused_before)| super::Timed { submitted, submit, nth_after_bind, minds: steps.len(), tokens, from, graph_reused: self.ctx.graphs_reused() > reused_before, profiled });
        if let (Err(_), Some(mind)) = (&decoded, lesson) {
            self.cancel_lesson(mind)?;
        }
        decoded.map_err(|message| {
            // The refusal says what the engine held when it refused (the M5, 2026-11-21: a cold 26-36k replay
            // prefill refused with no KV slot ~31 s in; the cause is not yet known).
            let occupied: Vec<(usize, Option<MindId>, Option<Pos>)> =
                self.streams.iter().enumerate().map(|(at, held)| (at, *held, self.ctx.memory_seq_pos_max(stream_at(at).seq()))).collect(); // cold: only when the engine refused a decode, for the refusal's probe
            continuum_base::probe!(
                class = "persona.engine.decode_refused",
                persona = ?first,
                minds = steps.len(),
                from = lead.from.get(),
                tokens = total,
                n_ctx = self.ctx.n_ctx(),
                n_ctx_seq = self.ctx.n_ctx_seq(),
                n_seq_max = self.ctx.n_seq_max(),
                n_batch = self.ctx.n_batch(),
                n_ubatch = self.ctx.n_ubatch(),
                streams = ?occupied,
                native = %message,
                "the engine refused a decode: what it held then"
            );
            let native = match message {
                llama::DecodeRefusal::ComputeFailed => Native::DeviceFailed(message.to_string()), // cold: only when the engine refused a decode
                // a full pool, typed: who gives room is the block layer's residency owner (card f3f7b030, slice b2)
                llama::DecodeRefusal::NoRoom => Native::NoRoom,
                other => Native::Reported(other.into()),
            };
            TierRefusal { tier: TIER, mind: first, reason: "the engine refused her decode", native }
        })?;
        Ok(self.submitted(first, timed))
    }

    pub(super) fn submitted(&mut self, mind: MindId, timed: Option<super::Timed>) -> Decoded {
        let landed = Rc::new(Cell::new(false));
        self.in_flight = Some(InFlight { landed: Rc::clone(&landed), mind, timed });
        Decoded { landed }
    }

    /// `steps` in their streams' order, and where each step's tokens sit in the caller's order. Every mind of
    /// `steps` is bound (checked by the caller).
    fn order_rows(&mut self, steps: &[(MindId, &Step)]) {
        let (streams, order) = (&self.streams, &mut self.order);
        order.caller_from.clear();
        let mut from = 0usize;
        for &(_, step) in steps {
            order.caller_from.push(from);
            from += step.tokens.as_slice().len();
        }
        order.engine_row.clear();
        order.engine_row.resize(from, 0);
        order.by_stream.clear();
        order.by_stream.extend(0..steps.len());
        order.by_stream.sort_unstable_by_key(|&at| streams.iter().position(|held| *held == Some(steps[at].0)));
    }

    /// A completion that has landed: nothing was submitted.
    fn landed_now(&self) -> Decoded {
        Decoded { landed: Rc::new(Cell::new(true)) }
    }
}
