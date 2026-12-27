//! A lesson longer than one window, walked exactly (MIND-PARTS.md §8c point 4; the fork's `llama_opt_learn_windows`):
//! its rows on a sequence of its own, the context rows unlabelled and the reply rows labelled, through the windows its
//! plan made. Each step is one unit of the walk: a window of context decoded, a window's forward under her shadow, or a
//! window's reverse with its gradient carried into the windows before it, and the last reverse commits one optimizer
//! step, the same step as the whole lesson in one graph (`test-walk-exact`, any windows). Between steps the context
//! serves every other sequence: the walk holds no borrow of it, only its own buffers, and is lent the context per step.
//! Her shadow is selected in place ([`Learner::select`]); its optimizer allocations ask its lease.

use std::num::{NonZeroU32, NonZeroU64};
use std::ptr::NonNull;

use super::*;

/// What one step of a walk did, the lane's measure of the window it granted: rows decoded (context, a forward, a
/// replay) and rows trained (a reverse).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkUnit {
    pub decoded: u32,
    pub trained: u32,
    pub progress: Progress,
}

/// How a walk ended, from her shadow's own native step count.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Walked {
    /// One optimizer step (or more) committed to her shadow.
    Learned { steps: NonZeroU64, loss: Option<f64> },
    /// Ended with nothing committed: cancelled before its last reverse.
    Unchanged,
    /// Native code marks her shadow's effects uncertain: never kept or published as learned.
    Uncertain { steps: u64 },
}

/// A lesson being walked. Its owner steps it with the context it began on, one granted window at a time, and ends it
/// ([`Walking::finish`] or [`Walking::cancel`]): while it lives the context's optimizer is the walk's.
#[must_use = "a walk holds the context's optimizer until its owner finishes or cancels it"]
pub struct Walking {
    seq: i32,
    shadow: ShadowKey,
    steps_before: i64,
    result: NonNull<sys::ggml_opt_result>,
    ended: bool,
    /// The lesson's tokens and labels, alive while native code reads them.
    _buffers: (Vec<i32>, Vec<i32>),
}

impl Learner<'_, '_> {
    /// Begin walking a lesson on `seq`, an empty sequence of its own: `tokens[i]` with `labels[i]` the target after
    /// it (`Unlabelled` for the context before the reply), through `windows` (each window's rows, in order, summing
    /// to the lesson's). `shadow` must be the selected one ([`Learner::select`]).
    pub fn walk(&mut self, shadow: &Shadow, seq: i32, tokens: &[i32], labels: &[Label], windows: &[NonZeroU32]) -> Result<Walking, LearnRefusal> {
        let refused = |message: String| LearnRefusal { step: "walk", message };
        if labels.len() != tokens.len() {
            return Err(refused(format!("{} labels for {} tokens", labels.len(), tokens.len())));
        }
        let n = i32::try_from(tokens.len()).map_err(|_| refused("a lesson longer than a position holds".into()))?;
        let mut ends = Vec::with_capacity(windows.len());
        let mut end = 0_u32;
        for rows in windows {
            end = end.checked_add(rows.get()).ok_or_else(|| refused("windows longer than a position holds".into()))?;
            ends.push(end);
        }
        if i64::from(end) != i64::from(n) {
            return Err(refused(format!("windows cover {end} rows, the lesson has {n}")));
        }
        let n_ends = u32::try_from(ends.len()).map_err(|_| refused("more windows than a count holds".into()))?;
        let Some(result) = NonNull::new(unsafe { sys::ggml_opt_result_init() }) else {
            return Err(refused("no result".into()));
        };
        let tokens = tokens.to_vec();
        let labels: Vec<i32> = labels.iter().map(|label| label.native()).collect();
        let key = ShadowKey::of(&shadow.adapter);
        let ctx = self.ctx.as_ptr();
        let steps_before = unsafe { sys::llama_opt_shadow_steps(ctx, key.0.as_ptr()) };
        // its context is decoded by the walk itself (n_cached 0), and nothing is restored after (n_restore 0): the
        // sequence ends empty, as it began
        let begun = unsafe { sys::llama_opt_learn_begin(ctx, seq, 0, tokens.as_ptr(), labels.as_ptr(), n, std::ptr::null(), 0, result.as_ptr()) };
        if !begun {
            unsafe { sys::ggml_opt_result_free(result.as_ptr()) };
            return Err(self.refusal("walk_begin"));
        }
        let walk = Walking { seq, shadow: key, steps_before, result, ended: false, _buffers: (tokens, labels) };
        if !unsafe { sys::llama_opt_learn_windows(ctx, ends.as_ptr(), n_ends) } {
            let refusal = self.refusal("walk_windows");
            // begun but not windowed: drained and run out, so the optimizer is free again
            walk.cancel(self)?;
            return Err(refusal);
        }
        Ok(walk)
    }
}

impl Learner<'_, '_> {
    /// What the last step of the open walk or reply did: the rows it decoded and the rows it trained.
    pub fn last_unit(&mut self) -> (u32, u32) {
        let unit = unsafe { sys::llama_opt_learn_last_unit(self.ctx.as_ptr()) };
        (unit.decoded, unit.trained)
    }

    /// The most rows the open walk's reverse units train from the next one on (the fork's `llama_opt_learn_widest`). False
    /// when no walk in tiles is open.
    pub fn widest(&mut self, rows: std::num::NonZeroU32) -> bool {
        // SAFETY: the learner holds the live context; native code reads the count and sets one field of an open reply
        unsafe { sys::llama_opt_learn_widest(self.ctx.as_ptr(), rows.get()) }
    }
}

impl Walking {
    /// The sequence it walks.
    pub fn seq(&self) -> i32 {
        self.seq
    }

    /// One unit: the next window of its plan. After the walk ended, a refusal: native code is never stepped past it.
    pub fn step(&mut self, learner: &mut Learner<'_, '_>) -> Result<WalkUnit, LearnRefusal> {
        if self.ended {
            return Err(LearnRefusal { step: "walk_step", message: "the walk has ended".into() });
        }
        let ctx = learner.ctx.as_ptr();
        let status = unsafe { sys::llama_opt_learn_step(ctx) };
        let unit = unsafe { sys::llama_opt_learn_last_unit(ctx) };
        let progress = if status == sys::llama_opt_learn_status_LLAMA_OPT_LEARN_MORE {
            Progress::More
        } else if status == sys::llama_opt_learn_status_LLAMA_OPT_LEARN_DONE {
            self.ended = true;
            Progress::Done
        } else if status == sys::llama_opt_learn_status_LLAMA_OPT_LEARN_AWAY {
            // her mind is saved out: nothing ran, and the walk is still open for her return
            return Err(learner.refusal("walk_step"));
        } else {
            self.ended = true;
            return Err(learner.refusal("walk_step"));
        };
        Ok(WalkUnit { decoded: unit.decoded, trained: unit.trained, progress })
    }

    /// Step to its end and say what it committed.
    pub fn finish(mut self, learner: &mut Learner<'_, '_>) -> Result<Walked, LearnRefusal> {
        while !self.ended {
            self.step(learner)?;
        }
        let ctx = learner.ctx.as_ptr();
        let after = unsafe { sys::llama_opt_shadow_steps(ctx, self.shadow.0.as_ptr()) };
        let committed = committed_steps(self.steps_before, after);
        if unsafe { sys::llama_opt_shadow_quarantined(self.shadow.0.as_ptr()) } {
            return Ok(Walked::Uncertain { steps: committed });
        }
        let (mut loss, mut uncertainty) = (0.0_f64, 0.0_f64);
        unsafe { sys::ggml_opt_result_loss(self.result.as_ptr(), &mut loss, &mut uncertainty) };
        Ok(match NonZeroU64::new(committed) {
            Some(steps) => Walked::Learned { steps, loss: loss.is_finite().then_some(loss) },
            None => Walked::Unchanged,
        })
    }

    /// Stop it: no further gradient, and what remains only empties its sequence. Nothing commits.
    pub fn cancel(mut self, learner: &mut Learner<'_, '_>) -> Result<Walked, LearnRefusal> {
        let ctx = learner.ctx.as_ptr();
        unsafe { sys::llama_opt_learn_drain(ctx) };
        // its mind saved out, native code ended it at the drain: nothing is left to step
        self.ended = self.ended || !unsafe { sys::llama_opt_learn_open(ctx) };
        self.finish(learner)
    }
}

impl Drop for Walking {
    fn drop(&mut self) {
        // native code reads the result until the walk ends; an unended walk's result outlives it rather than dangle
        if self.ended {
            unsafe { sys::ggml_opt_result_free(self.result.as_ptr()) };
        }
    }
}
