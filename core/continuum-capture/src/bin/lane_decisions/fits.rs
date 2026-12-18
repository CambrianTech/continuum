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
use continuum_sage::decide::{Chunk, ChunkCurve, ChunkFit, Fraction, Measured, Ridge};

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
    /// Her prompt tokens still to prefill when the step was issued.
    remaining: u64,
}

fn steps(windows: &[&Window]) -> Vec<Step> {
    let mut out = Vec::new();
    for window in windows {
        for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
            let Standing::Terminal(issue, outcome) = standing else { continue };
            let Some(mind) = super::stepped(issue) else { continue };
            let (Phase::Prefill { at, remaining }, Measured::Value(tokens)) = (mind.phase, outcome.tokens) else { continue };
            let took = outcome.engine.saturating_sub(outcome.switching).as_secs_f64();
            if tokens == 0 || !(took > 0.0) {
                continue;
            }
            // the lane's cost model as recorded with her (fixed part, time a token, depth part), when measured
            let live = match (mind.step.measured(), mind.overhead.measured()) {
                (Some(per_unit), Some(fixed)) => Some(continuum_sage::decide::Rising { fixed, per_unit, depth: mind.depth.value() }.cost(tokens)),
                _ => None,
            };
            let switched = matches!(&issue.verdict, continuum_capture::decision_frames::RecordedVerdict::Chosen { action: lane::Action::Switch(_), .. } | continuum_capture::decision_frames::RecordedVerdict::Forced(lane::Action::Switch(_)));
            out.push(Step { mind: mind.mind, tokens, at, took, live, switched, remaining });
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
    /// Her whole history split by how the step began: continuing her, or bringing her in.
    continuing: ChunkFit,
    brought_in: ChunkFit,
    ridge: Ridge<3, 1>,
    curve: ChunkCurve,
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
    let (mut curved, mut curved_x) = (Errors::default(), Errors::default());
    let curve = |fit: &Fits, step: &Step| fit.curve.seconds(step.tokens, step.at).value();
    // the quarter fit's error and took / predicted, after a switch against after continuing
    let (mut after_switch, mut after_continue) = (Errors::default(), Errors::default());
    let (mut ratio_switch, mut ratio_continue) = (Vec::new(), Vec::new());
    let mut last: HashMap<PersonaId, u64> = HashMap::new();
    for step in &steps {
        let fit = fits.entry(step.mind).or_insert_with(|| Fits {
            level: continuum_sage::decide::Ewma::new(Fraction::QUARTER),
            quarter: ChunkFit::new(Fraction::QUARTER),
            long: ChunkFit::new(Fraction::reciprocal(memory)),
            continuing: ChunkFit::new(Fraction::reciprocal(memory)),
            brought_in: ChunkFit::new(Fraction::reciprocal(memory)),
            ridge: Ridge::adapting(memory, [step.took]),
            curve: ChunkCurve::new(Fraction::reciprocal(memory)),
        });
        let cost = |fit: &ChunkFit| match fit.fit() {
            Measured::Value(cost) => Some(cost.fixed + step.tokens as f64 * (cost.per_token + cost.depth * (step.at as f64 + step.tokens as f64 / 2.0))),
            Measured::Unmeasured => None,
        };
        let shaped = cost(&fit.long).and_then(|long| fit.level.mean().value().map(|level| long * level));
        leveled.add(shaped, step.took);
        curved.add(curve(fit, step), step.took);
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
            curved_x.add(curve(fit, step), step.took);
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
        fit.curve.observe(chunk);
        fit.long.observe(chunk);
        if step.switched { fit.brought_in.observe(chunk) } else { fit.continuing.observe(chunk) }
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
    curved.report("curve by size range 1/N", steps.len());
    after_switch.report("1/4 after a switch", steps.len());
    after_continue.report("1/4 continuing", steps.len());
    for (name, ratios) in [("after a switch", &mut ratio_switch), ("continuing", &mut ratio_continue)] {
        ratios.sort_by(f64::total_cmp);
        let at = |q: f64| ratios.get(((ratios.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: no steps of this kind, shown as NaN
        println!("  took / predicted {name}: p10 {:.2}, p50 {:.2}, p90 {:.2}", at(0.1), at(0.5), at(0.9));
    }
    // the swap's cost hidden in the step after it: each mind's fixed part fitted on her continuing steps against her
    // steps after a switch, and what each predicts for the same 256-token chunk at her median depth
    let mut paired = Vec::new();
    for (mind, fit) in &fits {
        let (Measured::Value(c), Measured::Value(b)) = (fit.continuing.fit(), fit.brought_in.fit()) else { continue };
        let depth = { let mut d: Vec<u64> = steps.iter().filter(|s| s.mind == *mind).map(|s| s.at).collect(); d.sort_unstable(); d[d.len() / 2] as f64 };
        let at = |cost: &continuum_sage::decide::ChunkCost| cost.fixed + 256.0 * (cost.per_token + cost.depth * (depth + 128.0));
        paired.push((c.fixed, b.fixed, at(&c), at(&b)));
    }
    paired.sort_by(|a, b| (a.3 - a.2).total_cmp(&(b.3 - b.2)));
    if !paired.is_empty() {
        let mid = paired[paired.len() / 2];
        let mean = |f: fn(&(f64, f64, f64, f64)) -> f64| paired.iter().map(f).sum::<f64>() / paired.len() as f64 * 1e3;
        println!("swap cost in the next step, {} minds with both kinds fitted: fixed part continuing {:.1} ms, after a switch {:.1} ms (means); a 256-token chunk at her median depth continuing {:.1} ms, after a switch {:.1} ms (means); median mind's difference {:.1} ms", paired.len(), mean(|p| p.0), mean(|p| p.1), mean(|p| p.2), mean(|p| p.3), (mid.3 - mid.2) * 1e3);
    }
    println!("steps whose size changed at least 4x from her previous step:");
    live_x.report("live", steps.len());
    quarter_x.report("chunkfit 1/4", steps.len());
    long_x.report("chunkfit 1/N", steps.len());
    ridge_x.report("ridge adapting", steps.len());
    leveled_x.report("long shape x 1/4 level", steps.len());
    curved_x.report("curve by size range 1/N", steps.len());
}

/// The swap's cost outside the engine: for each decision, the wall time until the next decision was issued less the
/// engine time its step took, the Core's dead time around a step, split by whether the next step brought a mind in
/// (a swap's binding, paging and the tier's work happen there, where the lane's `engine` and `switching` never see it).
/// Every recorded prefill step by its depth and its size, each cell's steps and its median milliseconds a token
/// (`--shape`): whether a step's time is one line in its tokens, or a kernel's regimes (Metal's flash attention reads
/// the whole cache once per query below 20 queries; stock llama-bench at 131k: 8 tokens 201 ms, 64 tokens 259 ms).
pub fn shape(windows: &[&Window]) {
    const DEPTHS: [u64; 5] = [0, 25_000, 50_000, 100_000, 150_000];
    const SIZES: [u64; 7] = [1, 8, 20, 64, 256, 1_024, 4_096];
    let mut cells: Vec<Vec<Vec<f64>>> = vec![vec![Vec::new(); SIZES.len()]; DEPTHS.len()];
    for step in steps(windows) {
        let (Some(d), Some(s)) = (DEPTHS.iter().rposition(|&d| step.at >= d), SIZES.iter().rposition(|&s| step.tokens >= s)) else { continue };
        cells[d][s].push(step.took * 1_000.0 / step.tokens as f64);
    }
    print!("{:>9}", "depth\\n");
    for s in SIZES { print!("{:>16}", format!(">={s}")); }
    println!();
    for (d, row) in cells.iter_mut().enumerate() {
        print!("{:>9}", format!(">={}k", DEPTHS[d] / 1_000));
        for cell in row.iter_mut() {
            cell.sort_by(f64::total_cmp);
            match cell.get(cell.len() / 2) {
                Some(median) => print!("{:>16}", format!("{} @{median:.2}ms/t", cell.len())),
                None => print!("{:>16}", "-"),
            }
        }
        println!();
    }
}

pub fn gaps(windows: &[&Window]) {
    use continuum_sage::decide::capture::{Boundary, Side};
    // per window, issues in order: (issued at, switch?, the step's engine time once its outcome is seen)
    let (mut before_switch, mut before_continue): (Vec<f64>, Vec<f64>) = (Vec::new(), Vec::new());
    let (mut wall, mut engine_total) = (0.0, 0.0);
    for window in windows {
        let mut issues: Vec<(f64, bool, Option<f64>)> = Vec::new();
        let mut index: HashMap<continuum_sage::decide::capture::Key, usize> = HashMap::new();
        for (at, event) in window.events.iter() {
            let t = at.since_origin().as_secs_f64();
            match event.boundary() {
                Side::Issued(issue) => {
                    let switched = matches!(&issue.verdict, continuum_capture::decision_frames::RecordedVerdict::Chosen { action: lane::Action::Switch(_), .. } | continuum_capture::decision_frames::RecordedVerdict::Forced(lane::Action::Switch(_)));
                    index.insert(event.key(), issues.len());
                    issues.push((t, switched, None));
                }
                Side::Terminal(outcome) => {
                    if let Some(&at) = index.get(&event.key()) {
                        issues[at].2 = Some(outcome.engine.as_secs_f64());
                    }
                }
            }
        }
        for pair in issues.windows(2) {
            let ((t0, _, engine), (t1, next_switch, _)) = (pair[0], pair[1]);
            let Some(engine) = engine else { continue };
            let gap = t1 - t0;
            // a gap past a second is the Core idle with nobody ready, not work around a step
            if !(gap > 0.0 && gap < 1.0) {
                continue;
            }
            wall += gap;
            engine_total += engine.min(gap);
            let dead = (gap - engine).max(0.0);
            if next_switch { before_switch.push(dead) } else { before_continue.push(dead) }
        }
    }
    for (name, dead) in [("before a switch", &mut before_switch), ("before continuing", &mut before_continue)] {
        dead.sort_by(f64::total_cmp);
        let at = |q: f64| dead.get(((dead.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN) * 1e3; // unwrap_or: none of this kind, NaN
        println!("  dead time {name}: {} gaps, p50 {:.1} ms, p90 {:.1} ms, total {:.0} s", dead.len(), at(0.5), at(0.9), dead.iter().sum::<f64>());
    }
    println!("  of {:.0} s of wall time between steps under a second apart, the engine ran {:.0} s ({:.0}%)", wall, engine_total, 100.0 * engine_total / wall);
}

/// One prefill can span several switches and decision windows.
#[derive(Default)]
struct Prefill {
    last: usize,
    remaining: u64,
    tokens: u64,
    depth_work: f64,
    interruptions: u64,
    engine: f64,
    steps: u64,
}

impl Prefill {
    fn observe(&mut self, index: usize, step: &Step) {
        self.last = index;
        self.remaining = step.remaining;
        self.tokens += step.tokens;
        let tokens = step.tokens as f64;
        self.depth_work += tokens * (step.at as f64 + tokens / 2.0);
        if self.steps > 0 && step.switched {
            self.interruptions += 1;
        }
        self.engine += step.took;
        self.steps += 1;
    }

    fn in_completion_order(steps: &[Step]) -> Vec<Self> {
        let mut open: HashMap<PersonaId, usize> = HashMap::new();
        let mut rows: Vec<Self> = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            let row = match open.get(&step.mind) {
                Some(&row) if step.remaining < rows[row].remaining => row,
                _ => {
                    let row = rows.len();
                    open.insert(step.mind, row);
                    rows.push(Self::default());
                    row
                }
            };
            rows[row].observe(index, step);
        }
        // Ridge discounts earlier samples. Use the last observed step even
        // for partial prefills at cutoff, independent of map iteration order.
        rows.sort_unstable_by_key(|row| row.last);
        rows
    }
}

/// What a switch costs, measured over the whole situation (Joel, 2026-12-02: "it thinks it's zero so it can't
/// optimize... measure the whole situation and use that in the equation"): each prefill, from her first step to her
/// last, as one sample of `engine time = a + tokens x per_token + depth work x depth + interruptions x switch`. An
/// interruption is a step that brought her back in after another mind stepped. Every cost a switch causes (the chunk cut
/// short and the fixed part it adds, a cold cache, a drain, a refetch) lands in her total, so the coefficient on
/// interruptions is the measured marginal cost of a switch, whatever its mechanism. Fitted by sage's `Ridge` (one
/// owner of least squares), features divided by their means for conditioning only.
pub fn switch_cost(windows: &[&Window]) -> Option<super::world::NodeCosts> {
    let prefills = Prefill::in_completion_order(&steps(windows));
    if prefills.len() < 8 {
        println!("  switch cost: {} prefills, too few to fit", prefills.len());
        return None;
    }
    let n = prefills.len() as f64;
    let mean = |value: fn(&Prefill) -> f64| prefills.iter().map(value).sum::<f64>() / n;
    let (mt, md, mi) = (mean(|p| p.tokens as f64), mean(|p| p.depth_work), mean(|p| p.interruptions as f64).max(f64::MIN_POSITIVE));
    let ms = mean(|p| p.steps as f64);
    // the same with her step count beside her interruptions: the steps' fixed parts apart, so the coefficient on
    // interruptions is what a switch costs beyond the extra step it forces (what a replay that steps her chunks itself adds)
    let memory_steps = std::num::NonZeroUsize::new(prefills.len()).unwrap_or(std::num::NonZeroUsize::MIN); // unwrap_or: len is at least 8
    let mut with_steps: Ridge<5, 1> = Ridge::new(memory_steps);
    for p in &prefills {
        if let Err(refused) = with_steps.observe(&[1.0, p.tokens as f64 / mt, p.depth_work / md, p.interruptions as f64 / mi, p.steps as f64 / ms], &[p.engine]) {
            println!("  ridge refused a prefill: {refused:?}");
        }
    }
    let at_steps = |interruptions: f64, steps: f64| with_steps.predict(&[1.0, 1.0, 1.0, interruptions / mi, steps / ms]).mean[0];
    let (step_cost, switch_beyond) = (at_steps(mi, ms + 1.0) - at_steps(mi, ms), at_steps(mi + 1.0, ms) - at_steps(mi, ms));
    println!("  with steps apart: {:.0} ms a step (its fixed part), {:.0} ms a switch beyond the step it forces; {:.1} steps a prefill", step_cost * 1e3, switch_beyond * 1e3, ms);
    let mut ridge: Ridge<4, 1> = Ridge::new(memory_steps);
    for p in &prefills {
        if let Err(refused) = ridge.observe(&[1.0, p.tokens as f64 / mt, p.depth_work / md, p.interruptions as f64 / mi], &[p.engine]) {
            println!("  ridge refused a prefill: {refused:?}");
        }
    }
    // the coefficient on interruptions: the predicted time with one more, less the time without
    let at = |interruptions: f64| ridge.predict(&[1.0, 1.0, 1.0, interruptions / mi]).mean[0];
    let per_switch = at(mi + 1.0) - at(mi);
    let interrupted: f64 = prefills.iter().map(|p| p.interruptions as f64).sum();
    let engine: f64 = prefills.iter().map(|p| p.engine).sum();
    println!(
        "  switch cost over the whole situation: {} prefills, mean {:.0} tokens and {:.1} interruptions each; {:.0} ms a switch (marginal, all mechanisms); {:.0} interruptions x that = {:.0} s of {:.0} s prefill engine time ({:.0}%)",
        prefills.len(), mt, mi, per_switch * 1e3, interrupted, interrupted * per_switch, engine, 100.0 * interrupted * per_switch / engine
    );
    Some(super::world::NodeCosts { step: std::time::Duration::from_secs_f64(step_cost.max(0.0)), switch: std::time::Duration::from_secs_f64(switch_beyond.max(0.0)) })
}

#[cfg(test)]
mod tests {
    use super::{PersonaId, Prefill, Step};

    // What this catches: flushing open prefills in map order changes the cost fit
    // between replays. A switch onto a new prefill is not an interruption.
    #[test]
    fn interleaved_prefills_follow_last_step_and_count_only_returns() {
        let step = |id, remaining| Step {
            mind: PersonaId(uuid::Uuid::from_u128(id)),
            tokens: 1,
            at: 0,
            took: 0.25,
            live: None,
            switched: true,
            remaining,
        };
        let rows = Prefill::in_completion_order(&[step(1, 3), step(2, 1), step(1, 2), step(1, 2), step(3, 1)]);
        assert_eq!(rows.iter().map(|p| p.last).collect::<Vec<_>>(), [1, 2, 3, 4]);
        assert_eq!(rows.iter().map(|p| p.interruptions).collect::<Vec<_>>(), [0, 1, 0, 0]);
        assert_eq!(rows[1].tokens, 2);
        assert_eq!(rows[1].engine, 0.5);
    }
}
