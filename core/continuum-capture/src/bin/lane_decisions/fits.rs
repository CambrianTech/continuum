//! Which estimator of a prefill step's time predicts the next step best, replayed over every recorded lane step in
//! order (`--fits`). Joel, 2026-12-02: "basic statistics sample size problem"; the lane's per-mind fit forgets at a
//! quarter (about four steps), and the chunks the wait wall sized were all about the same few tokens, so its fixed part
//! and time a token traded against each other (52 to 536 ms fixed within forty steps of one mind). Each estimator is
//! trained online per mind on the same steps, in the order they ran, and scored on the step it had not yet seen:
//! - `live`: the cost the lane held for her when it issued the step (what sized it);
//! - `chunkfit 1/4`: the lane's own `ChunkFit` at its live smoothing, replayed;
//! - `chunkfit 1/N`: the same algebra remembering the lane's whole decision window;
//! - `ridge adapting`: sage's `Ridge` over the same features, its memory the steps since the world last surprised it.

use std::collections::HashMap;
use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::{at_cutoff, Standing};
use continuum_sage::decide::cases::lane::{self, Phase};
use continuum_sage::decide::{Chunk, ChunkFit, Fraction, Measured, Ridge};

use super::Window;

/// One recorded prefill step: whose, how many tokens from which position, how long it took, and what the lane predicted.
struct Step {
    mind: PersonaId,
    tokens: u64,
    at: u64,
    took: f64,
    live: Option<f64>,
    /// Brought in by this decision (a switch), rather than continuing.
    switched: bool,
}

fn steps(windows: &[&Window]) -> Vec<Step> {
    let mut out = Vec::new();
    for window in windows {
        for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
            let Standing::Terminal(issue, outcome) = standing else { continue };
            let Some(mind) = super::stepped(issue) else { continue };
            let (Phase::Prefill { at, .. }, Measured::Value(tokens)) = (mind.phase, outcome.tokens) else { continue };
            let took = outcome.engine.saturating_sub(outcome.switching).as_secs_f64();
            if tokens == 0 || !(took > 0.0) {
                continue;
            }
            let live = lane::chunk_cost(mind).map(|cost| cost.cost(tokens));
            let switched = matches!(&issue.verdict, continuum_capture::decision_frames::RecordedVerdict::Chosen { action: lane::Action::Switch(_), .. } | continuum_capture::decision_frames::RecordedVerdict::Forced(lane::Action::Switch(_)));
            out.push(Step { mind: mind.mind, tokens, at, took, live, switched });
        }
    }
    out
}

/// The relative errors of one estimator's predictions, scored on steps it had not seen.
#[derive(Default)]
struct Errors(Vec<f64>);

impl Errors {
    fn add(&mut self, predicted: Option<f64>, took: f64) {
        if let Some(predicted) = predicted.filter(|p| p.is_finite()) {
            self.0.push((predicted - took).abs() / took);
        }
    }

    fn report(&mut self, name: &str, of: usize) {
        self.0.sort_by(f64::total_cmp);
        let at = |q: f64| self.0.get(((self.0.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: an estimator that never predicted has no quantile, shown as NaN
        println!("  {name:>16}: predicted {:>6} of {of} steps, relative error p50 {:.3}, p90 {:.3}, mean {:.3}", self.0.len(), at(0.5), at(0.9), self.0.iter().sum::<f64>() / self.0.len() as f64);
    }
}

/// Per mind: the two ChunkFits and the ridge, trained online.
struct Fits {
    /// The level: a quarter-weighted mean of took / the long fit's prediction (the shape from long history, the level from now).
    level: continuum_sage::decide::Ewma,
    quarter: ChunkFit,
    long: ChunkFit,
    ridge: Ridge<3, 1>,
}

pub fn run(windows: &[&Window]) {
    let steps = steps(windows);
    if steps.is_empty() {
        println!("  no prefill steps recorded");
        return;
    }
    // features on about one, as the ridge's prior expects: tokens by the largest chunk, depth work by its largest
    let most_tokens = steps.iter().map(|s| s.tokens).max().map_or(1.0, |m| m as f64); // map_or: steps is not empty
    let work = |s: &Step| s.tokens as f64 * (s.at as f64 + s.tokens as f64 / 2.0);
    let most_work = steps.iter().map(work).fold(1.0, f64::max);
    let features = |s: &Step| [1.0, s.tokens as f64 / most_tokens, work(s) / most_work];
    let memory = lane::DECISIONS;
    let mut fits: HashMap<PersonaId, Fits> = HashMap::new();
    let (mut live, mut quarter, mut long, mut ridge) = (Errors::default(), Errors::default(), Errors::default(), Errors::default());
    // the same scores on the steps whose size differs at least four times from the mind's previous one: what a sizing
    // decision asks of the fit (the cost of a chunk unlike the last), not the next chunk like the last
    let (mut live_x, mut quarter_x, mut long_x, mut ridge_x) = (Errors::default(), Errors::default(), Errors::default(), Errors::default());
    let (mut leveled, mut leveled_x) = (Errors::default(), Errors::default());
    // the quarter fit's error and took / predicted, after a switch against after continuing
    let (mut after_switch, mut after_continue) = (Errors::default(), Errors::default());
    let (mut ratio_switch, mut ratio_continue) = (Vec::new(), Vec::new());
    let mut last: HashMap<PersonaId, u64> = HashMap::new();
    for step in &steps {
        let fit = fits.entry(step.mind).or_insert_with(|| Fits {
            level: continuum_sage::decide::Ewma::new(Fraction::QUARTER),
            quarter: ChunkFit::new(Fraction::QUARTER),
            long: ChunkFit::new(Fraction::reciprocal(memory)),
            ridge: Ridge::adapting(memory, [step.took]),
        });
        let cost = |fit: &ChunkFit| match fit.fit() {
            Measured::Value(cost) => Some(cost.fixed + step.tokens as f64 * (cost.per_token + cost.depth * (step.at as f64 + step.tokens as f64 / 2.0))),
            Measured::Unmeasured => None,
        };
        let shaped = cost(&fit.long).and_then(|long| fit.level.mean().value().map(|level| long * level));
        leveled.add(shaped, step.took);
        live.add(step.live, step.took);
        quarter.add(cost(&fit.quarter), step.took);
        if let Some(predicted) = cost(&fit.quarter).filter(|p| *p > 0.0) {
            if step.switched { after_switch.add(Some(predicted), step.took); ratio_switch.push(step.took / predicted) } else { after_continue.add(Some(predicted), step.took); ratio_continue.push(step.took / predicted) }
        }
        long.add(cost(&fit.long), step.took);
        ridge.add(Some(fit.ridge.predict(&features(step)).mean[0]), step.took);
        let previous = last.insert(step.mind, step.tokens);
        if previous.is_some_and(|before| before.max(step.tokens) >= 4 * before.min(step.tokens)) {
            leveled_x.add(shaped, step.took);
            live_x.add(step.live, step.took);
            quarter_x.add(cost(&fit.quarter), step.took);
            long_x.add(cost(&fit.long), step.took);
            ridge_x.add(Some(fit.ridge.predict(&features(step)).mean[0]), step.took);
        }
        let chunk = Chunk { tokens: step.tokens, at: step.at, took: Duration::from_secs_f64(step.took) };
        if let Some(long) = cost(&fit.long).filter(|long| *long > 0.0) {
            fit.level.observe(step.took / long);
        }
        fit.quarter.observe(chunk);
        fit.long.observe(chunk);
        if let Err(refused) = fit.ridge.observe(&features(step), &[step.took]) {
            println!("  ridge refused a step: {refused:?}");
        }
    }
    println!("{} prefill steps, {} minds; scored on each mind's next step before it is learned", steps.len(), fits.len());
    live.report("live", steps.len());
    quarter.report("chunkfit 1/4", steps.len());
    long.report("chunkfit 1/N", steps.len());
    ridge.report("ridge adapting", steps.len());
    leveled.report("long shape x 1/4 level", steps.len());
    after_switch.report("1/4 after a switch", steps.len());
    after_continue.report("1/4 continuing", steps.len());
    for (name, ratios) in [("after a switch", &mut ratio_switch), ("continuing", &mut ratio_continue)] {
        ratios.sort_by(f64::total_cmp);
        let at = |q: f64| ratios.get(((ratios.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: no steps of this kind, shown as NaN
        println!("  took / predicted {name}: p10 {:.2}, p50 {:.2}, p90 {:.2}", at(0.1), at(0.5), at(0.9));
    }
    println!("steps whose size changed at least 4x from her previous step:");
    live_x.report("live", steps.len());
    quarter_x.report("chunkfit 1/4", steps.len());
    long_x.report("chunkfit 1/N", steps.len());
    ridge_x.report("ridge adapting", steps.len());
    leveled_x.report("long shape x 1/4 level", steps.len());
}
