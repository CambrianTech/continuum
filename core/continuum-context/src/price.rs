//! What holding context costs an act, in seconds, measured on the node and model that serve it
//! (card 7b7a696a). Every token held slows every act: attention reads the whole KV while each
//! output token decodes and while each fresh token prefills, and the M5's MoE is memory-bandwidth
//! bound. The regression this measures (the M5, 2026-11-07): the pool regrew 152,832 -> 755,456
//! tokens, her prompts went from ~30k to 35-75k tokens, and the median act from 50 s to 104 s.
//!
//! Three lines, each fitted to her acts' own engine timings (`GenerationTiming`):
//! - decode seconds per output token against the context it decoded over (input + half the
//!   output), each act weighted by its output tokens;
//! - prefill seconds per fresh token against the context it prefilled over (cached + half the
//!   fresh), each act weighted by its fresh tokens;
//! - fresh tokens per act against the prompt: a held token is prefilled again whenever her cache
//!   is lost or her view turns over, so a larger context also brings more fresh tokens per act.
//!
//! An act's seconds holding `context` tokens is then `output x decode(context + output/2) +
//! fresh(context) x prefill(context - fresh/2)` at her mean output per act ([`ActTime::seconds`]),
//! and its derivative is the marginal seconds one more held token costs one act
//! ([`ActTime::seconds_per_token`]). A fourth line, engine seconds per act against the prompt, is
//! fitted directly beside them: the check the composed curve is held to. The fit keeps sufficient
//! statistics only (no sample list, no window to size); each slope carries its standard error;
//! too few acts to fit a line is the type [`ContextPrice::Unmeasured`], never a number.
//!
//! Each line forgets at the rate its own misses measure (`continuum_sage::decide::Surprise`): an act the line
//! mispredicts by more than its recent misses and its uncertainty explain cuts its memory to the acts since. A fit
//! that never forgot priced Atlas's 207k-token act at 18.7 s while her acts there took 74-155 s (the M5,
//! 2026-12-03): every act since her first, at contexts from 17.9k, outweighed the ones that cost what an act
//! costs now.
//!
//! The validator is `cargo run -p continuum-context --example replay -- --act-price`, which feeds a
//! node's prompt captures through this same fit.

/// One completed act's engine timing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActSample {
    /// The prompt's tokens (`usage.inputTokens`).
    pub input: u32,
    /// The prompt tokens the engine resumed from its cache (`timing.cachedTokens`).
    pub cached: u32,
    /// The prompt tokens it prefilled (`timing.prefillTokens`).
    pub fresh: u32,
    pub prefill_ms: f64,
    /// Output tokens decoded (`timing.decodeTokens`).
    pub output: u32,
    pub decode_ms: f64,
}

/// The fewest acts a line is fitted to (two parameters and one degree of freedom for its error): a line forgets no
/// further.
const FLOOR: std::num::NonZeroUsize = std::num::NonZeroUsize::MIN.saturating_add(2);
/// The most acts a line remembers: about a week of one resident's acts at the M5's pace. Her own misses cut it to the
/// acts since her engine or her work last changed what an act costs.
const CEILING: std::num::NonZeroUsize = std::num::NonZeroUsize::MIN.saturating_add(1_023);

/// A weighted least-squares line kept as running co-moments (West's update: stable where the
/// context's mean dwarfs its spread), each act's weight decayed by what its surprise keeps.
// `default`: a mind's saved fit from before its lines forgot lacks the new fields; it must still load (her working
// memory is refused whole otherwise: the M5, 2026-12-03, no resident acted for 1.5 h on "missing field `effective`"),
// and `ActTimeFit::forgets` then discards it.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Moments {
    acts: u32,
    /// The acts it remembers: each earlier act's share decays with what each later act keeps.
    effective: f64,
    weight: f64,
    mean_x: f64,
    mean_y: f64,
    sxx: f64,
    sxy: f64,
    syy: f64,
    /// Its measured memory (`Surprise`); `None` before its first.
    memory: Option<Remembered>,
    /// The smallest and largest contexts it remembers, each aged toward the mean by what every later act keeps:
    /// where it was measured. `None` before its first act, or in a fit saved before it kept them (no line until it
    /// observes again).
    low: Option<f64>,
    high: Option<f64>,
}

/// What a line's `Surprise` carries between acts: its span, and its recent squared miss once one is measured.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Remembered {
    span: f64,
    recent: Option<f64>,
}

impl Moments {
    fn observe(&mut self, x: f64, y: f64, weight: f64) {
        if !(weight > 0.0 && x.is_finite() && y.is_finite()) {
            return;
        }
        let keep = self.keep(x, y);
        // Its edges age as its acts do: an act it keeps whole keeps where it was measured (a trial past the top
        // widens the top at once), one it forgets pulls its edges toward the mean with its weight. Two standard
        // deviations stood here and lagged the largest context measured, so an upward trial never widened the
        // range it was tried past: Aiko's trials held ~37.5k for 15 min on a top of 33,729 -> 34,152 while her
        // view turned over every few minutes (the M5, 2026-12-03 on e370e4f997).
        let aged = |edge: Option<f64>| edge.map(|edge| self.mean_x + (edge - self.mean_x) * keep);
        self.low = Some(match aged(self.low) {
            Some(low) => low.min(x),
            None => x,
        });
        self.high = Some(match aged(self.high) {
            Some(high) => high.max(x),
            None => x,
        });
        self.weight *= keep;
        self.sxx *= keep;
        self.sxy *= keep;
        self.syy *= keep;
        self.effective = self.effective * keep + 1.0;
        self.acts += 1;
        self.weight += weight;
        let (dx, dy) = (x - self.mean_x, y - self.mean_y);
        self.mean_x += dx * weight / self.weight;
        self.mean_y += dy * weight / self.weight;
        self.sxx += weight * dx * (x - self.mean_x);
        self.sxy += weight * dx * (y - self.mean_y);
        self.syy += weight * dy * (y - self.mean_y);
    }

    /// What this act keeps of the line's past: its miss against the line, judged by its measured memory against its
    /// recent misses and the line's uncertainty at `x`. Before a line exists nothing is forgotten (nothing yet to
    /// expect).
    fn keep(&mut self, x: f64, y: f64) -> f64 {
        let Some(line) = self.line() else { return 1.0 };
        let mut surprise = match self.memory {
            Some(Remembered { span, recent }) => continuum_sage::decide::Surprise::<1>::resume(FLOOR, CEILING, span, [match recent {
                Some(square) => continuum_sage::decide::Measured::Value(square),
                None => continuum_sage::decide::Measured::Unmeasured,
            }]),
            None => continuum_sage::decide::Surprise::<1>::new(FLOOR, CEILING),
        };
        // the line's own uncertainty at `x`, per unit weight: a miss within it is ignorance, not a change
        let ignorance = self.residual() * (1.0 / self.weight + (x - self.mean_x).powi(2) / self.sxx);
        let keep = surprise.keep_holding([((y - line.at(x)).powi(2), ignorance)], self.effective);
        self.memory = Some(Remembered { span: surprise.span(), recent: surprise.recent()[0].value() });
        keep
    }

    /// The residual variance per unit weight, its degrees of freedom the acts it remembers less two.
    fn residual(&self) -> f64 {
        let slope = self.sxy / self.sxx;
        (self.syy - slope * self.sxy).max(0.0) / self.weight * self.effective / (self.effective - 2.0)
    }

    /// `self` and `other` as one fit (Chan's combination of weighted co-moments): two minds' acts on one engine read as
    /// the engine's. A fit that cannot say where it was measured (no edges: saved before it kept them) adds nothing.
    /// The pool is read, never observed into, so it carries no memory of its own.
    fn pooled(&self, other: &Self) -> Self {
        let (Some(low), Some(high)) = (other.low, other.high) else { return *self };
        let (Some(own_low), Some(own_high)) = (self.low, self.high) else { return Self { memory: None, ..*other } };
        let weight = self.weight + other.weight;
        let (dx, dy) = (other.mean_x - self.mean_x, other.mean_y - self.mean_y);
        let cross = self.weight * other.weight / weight;
        Self {
            acts: self.acts + other.acts,
            effective: self.effective + other.effective,
            weight,
            mean_x: self.mean_x + dx * other.weight / weight,
            mean_y: self.mean_y + dy * other.weight / weight,
            sxx: self.sxx + other.sxx + dx * dx * cross,
            sxy: self.sxy + other.sxy + dx * dy * cross,
            syy: self.syy + other.syy + dy * dy * cross,
            memory: None,
            low: Some(own_low.min(low)),
            high: Some(own_high.max(high)),
        }
    }

    /// The fitted line; `None` while it remembers fewer than three acts or has no spread in context (the slope and
    /// its error are then undetermined). The error counts each ACT as one observation: an act's tokens share one
    /// engine state, never independent draws. Its context is where the acts it remembers lie (its aged
    /// edges): measured inside, extrapolated outside.
    fn line(&self) -> Option<Line> {
        if self.effective < FLOOR.get() as f64 || !(self.sxx > 0.0 && self.weight > 0.0) {
            return None;
        }
        let (Some(low), Some(high)) = (self.low, self.high) else { return None };
        let slope = self.sxy / self.sxx;
        let residual = self.residual() * self.weight / self.effective;
        Some(Line {
            intercept: self.mean_y - slope * self.mean_x,
            slope,
            slope_se: (residual / self.sxx).sqrt(),
            intercept_se: (residual * (1.0 / self.weight + self.mean_x * self.mean_x / self.sxx)).sqrt(),
            acts: self.acts,
            context: (low.max(0.0) as u32, high.max(0.0) as u32), // whole tokens: a context is never negative
        })
    }
}

/// A quantity as a line in the context held: `intercept + slope x context`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub intercept: f64,
    pub slope: f64,
    /// One standard error of the slope.
    pub slope_se: f64,
    pub intercept_se: f64,
    /// The acts it was fitted to.
    pub acts: u32,
    /// The context those acts spanned: measured inside, extrapolated outside.
    pub context: (u32, u32),
}

impl Line {
    /// Fresh tokens per act when every held token is fresh: a cold act, over `context`.
    pub fn cold(context: (u32, u32)) -> Self {
        Line { intercept: 0.0, slope: 1.0, slope_se: 0.0, intercept_se: 0.0, acts: 0, context }
    }

    pub fn at(&self, context: f64) -> f64 {
        self.intercept + self.slope * context
    }
}

/// What the engine charges an act for each token it holds, on one model: decode and prefill seconds per token by
/// context, pooled over every mind it served. They are the engine's, never one mind's: a mind measures only the
/// contexts she held, and over a narrow one contention leaves her slopes noise. Aiko on the M5, 2026-12-16: 322 acts
/// on Qwen4, all between 276k and 386k tokens, every slope negative, so she was never priced, her view never
/// collapsed, and a 318k-char CI log stayed whole in it 76 acts after she read it, while Benchy and Atlas on the same
/// engine were priced and collapsed every act.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct EngineCost {
    decode: Moments,
    prefill: Moments,
}

impl EngineCost {
    /// The engine's cost as every fit in `fits` measured it: the minds it served on one model.
    pub fn pooled<'a>(fits: impl IntoIterator<Item = &'a ActTimeFit>) -> Self {
        fits.into_iter()
            .filter(|fit| fit.forgets)
            .fold(Self::default(), |pool, fit| Self { decode: pool.decode.pooled(&fit.decode), prefill: pool.prefill.pooled(&fit.prefill) })
    }
}

/// The running fit of one model's acts on one node.
#[derive(Debug, Clone, Copy, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ActTimeFit {
    decode: Moments,
    prefill: Moments,
    /// Absent in a fit saved by a build that kept warm acts apart (0b1450291, reverted): it loads
    /// empty and refills, never refusing her whole checkpoint (it did: every seat failed with
    /// "missing field `fresh`", the M5, 2026-11-11 00:43Z).
    #[serde(default)]
    fresh: Moments,
    observed: Moments,
    acts: u32,
    output: f64,
    /// Its lines forget (`Surprise`). A fit saved before they did cannot say how old its acts are, so it loads as no
    /// fit and refits from her next acts (Atlas's priced her at 18.7 s an act against 74-155 s, the M5, 2026-12-03).
    #[serde(default)]
    forgets: bool,
}

impl ActTimeFit {
    /// Fold one completed act in. An act with no output measures no decode, one with nothing fresh
    /// no prefill; both still count toward her output per act and her fresh tokens by context.
    pub fn observe(&mut self, act: &ActSample) {
        if !self.forgets {
            *self = Self { forgets: true, ..Self::default() };
        }
        self.acts += 1;
        self.output += f64::from(act.output);
        let input = f64::from(act.input);
        // A cold act (nothing resumed: a restart, a lost cache, a divergence before any checkpoint)
        // prefills her whole prompt whatever context she holds: its cause is the engine's state, not
        // her context's size. It still measures what a token costs to prefill and decode, but it is
        // no evidence of how many fresh tokens, or how many seconds, holding context brings an act.
        // Counted there, every restart read as "a large context is dear", the price held her window
        // small, the small window turned over every act or two, and the turnovers read the same way
        // (the M5, 2026-11-25: Aris held at 19k of 66k, a turnover every act or two).
        if act.cached > 0 {
            self.fresh.observe(input, f64::from(act.fresh), 1.0);
            self.observed.observe(input, (act.decode_ms + act.prefill_ms) / 1_000.0, 1.0);
        }
        if act.output > 0 {
            let over = input + f64::from(act.output) / 2.0;
            self.decode.observe(over, act.decode_ms / 1_000.0 / f64::from(act.output), f64::from(act.output));
        }
        if act.fresh > 0 {
            let over = f64::from(act.cached) + f64::from(act.fresh) / 2.0;
            self.prefill.observe(over, act.prefill_ms / 1_000.0 / f64::from(act.fresh), f64::from(act.fresh));
        }
    }

    /// The acts folded in.
    pub fn acts(&self) -> u32 {
        self.acts
    }

    /// What holding context costs her act at the `engine`'s cost per token (pooled over the minds it serves, her own
    /// acts among them), or `Unmeasured` while any line is undetermined or the marginal seconds at her mean context are
    /// within one standard error of none (a few acts' noise is never a price: it would collapse her on a slope nobody
    /// measured). Her fresh tokens, output and whole-act seconds per act are her own.
    pub fn price(&self, engine: &EngineCost) -> ContextPrice {
        if !self.forgets {
            return ContextPrice::Unmeasured;
        }
        let (Some(decode), Some(prefill), Some(observed)) = (engine.decode.line(), engine.prefill.line(), self.observed.line()) else {
            return ContextPrice::Unmeasured;
        };
        // Her fresh tokens per act when that line is measured and significant, else every held
        // token fresh: the dearest honest reading, replaced by her own once it is. A price that
        // cannot decide is never "unpriced": unpriced served her the whole window, her view grew
        // to its ceiling and her acts were refused there (the M5, 2026-11-11: Aris with an empty
        // line, then Atlas and Aiko with lines whose cold and warm acts left the slope noise, at
        // 100k-token prompts in 104,857-token windows).
        // The cold reading answers only an unknown FRESH line: seconds per token held must be
        // measured themselves (decode and prefill slopes outside their own error), or noise would
        // be priced as if it were the engine's cost.
        let output = self.output / f64::from(self.acts);
        let fitted = self.fresh.line().map(|line| (line, self.fresh.mean_x));
        let measured_cost = decode.slope > decode.slope_se && prefill.slope > prefill.slope_se;
        let cold = measured_cost.then(|| (Line::cold(observed.context), self.observed.mean_x));
        let composed = fitted.into_iter().chain(cold).map(|(fresh, typical)| (ActTime { decode, prefill, fresh, observed, output, curve: Curve::Composed }, typical));
        // When the parts are noise but her whole act's seconds rise with context measurably, that
        // curve prices her: contention hides the per-token trend, never the act's (Aris on the M5,
        // 2026-11-11: decode and prefill slopes inside their errors over 1,340 acts, the whole act
        // 1.26 s per 1k tokens held, +/- 0.21).
        let whole = (ActTime { decode, prefill, fresh: Line::cold(observed.context), observed, output, curve: Curve::Whole }, self.observed.mean_x);
        for (time, typical) in composed.chain([whole]) {
            if time.seconds_per_token(typical) > time.seconds_per_token_se(typical) {
                return ContextPrice::Measured(time);
            }
        }
        ContextPrice::Unmeasured
    }
}

/// Which of her measured curves an act's seconds come from: the most specific one measured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Curve {
    /// Decode, prefill and fresh tokens composed: what each held token costs, part by part.
    Composed,
    /// Her whole act's seconds against the context held, when its parts are noise and the whole
    /// is measured.
    Whole,
}

/// An act's seconds as a function of the context it holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActTime {
    /// Decode seconds per output token by context.
    pub decode: Line,
    /// Prefill seconds per fresh token by context.
    pub prefill: Line,
    /// Fresh tokens per act by prompt tokens.
    pub fresh: Line,
    /// Engine seconds per act by prompt tokens, fitted directly: the composed curve's check.
    pub observed: Line,
    /// Her mean output tokens per act.
    pub output: f64,
    /// Which curve its seconds come from.
    pub curve: Curve,
}

impl ActTime {
    /// The prompt contexts her acts were measured over: the curve is a measurement inside, an
    /// extrapolation outside, and a price choice never leaves it (`allocation::priced`).
    pub fn measured(&self) -> (u32, u32) {
        self.observed.context
    }

    /// Her fresh tokens per act holding `context`: never below none, never above the prompt.
    pub fn fresh_at(&self, context: f64) -> f64 {
        self.fresh.at(context).clamp(0.0, context.max(0.0))
    }

    /// Seconds one act spends holding `context` tokens, at her fitted fresh tokens per act.
    pub fn seconds(&self, context: f64) -> f64 {
        match self.curve {
            Curve::Composed => self.seconds_prefilling(context, self.fresh_at(context)),
            Curve::Whole => self.observed.at(context),
        }
    }

    /// Seconds one act spends holding `context` tokens when `fresh` of them are prefilled: the
    /// allocation dyno's epoch knows each act's fresh tokens (its tail, or a turnover's re-prefill).
    pub fn seconds_prefilling(&self, context: f64, fresh: f64) -> f64 {
        self.output * self.decode.at(context + self.output / 2.0) + fresh * self.prefill.at(context - fresh / 2.0)
    }

    /// The marginal seconds one more held token costs one act at `context`: d(seconds per act) /
    /// d(context tokens), the derivative of [`Self::seconds`].
    pub fn seconds_per_token(&self, context: f64) -> f64 {
        if self.curve == Curve::Whole {
            return self.observed.slope;
        }
        let fresh = self.fresh_at(context);
        let fresh_slope = if fresh <= 0.0 {
            0.0
        } else if fresh >= context {
            1.0
        } else {
            self.fresh.slope
        };
        self.output * self.decode.slope
            + fresh_slope * self.prefill.at(context - fresh / 2.0)
            + fresh * self.prefill.slope * (1.0 - fresh_slope / 2.0)
    }

    /// The seconds one more held token costs an act whose prompt is reused and `appended` tokens are new: what attending
    /// to it adds to her decode and to prefilling what she appends, the derivative of [`Self::seconds_prefilling`] with
    /// the fresh tokens fixed. Never [`Self::seconds_per_token`], which also prices the re-prefill her fitted fresh line
    /// grew with context (whole-view starts re-prefilled her view each act), so a cache decision that charges its own
    /// re-prefill counted it twice and held tokens cost about one prefill token each act (Aiko, the M5, 2026-12-13: a
    /// collapse every act, 5-12k of a 23-26k prompt re-prefilled). `None` on the whole-act curve, which cannot separate
    /// the two.
    pub fn seconds_per_held_token(&self, appended: f64) -> Option<f64> {
        match self.curve {
            Curve::Composed => Some(self.output * self.decode.slope + appended * self.prefill.slope),
            Curve::Whole => None,
        }
    }

    /// One standard error of [`Self::seconds_per_token`] at `context`, from the three slopes'
    /// errors (the lines are fitted independently).
    pub fn seconds_per_token_se(&self, context: f64) -> f64 {
        if self.curve == Curve::Whole {
            return self.observed.slope_se;
        }
        let fresh = self.fresh_at(context);
        let terms = [
            self.output * self.decode.slope_se,
            self.prefill.at(context - fresh / 2.0) * self.fresh.slope_se,
            fresh * self.prefill.slope_se,
        ];
        terms.iter().map(|term| term * term).sum::<f64>().sqrt()
    }
}

/// The price of context for one mind's act on the node and model serving her.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum ContextPrice {
    /// Too few acts to fit every line: no cost term, and her allocation's receipt says so.
    #[default]
    Unmeasured,
    Measured(ActTime),
}

#[cfg(test)]
mod tests;
