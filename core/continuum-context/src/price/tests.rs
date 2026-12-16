use super::*;

fn act(input: u32, fresh: u32, output: u32, decode_per_token: impl Fn(f64) -> f64, prefill_per_token: impl Fn(f64) -> f64) -> ActSample {
    let cached = input - fresh;
    ActSample {
        input,
        cached,
        fresh,
        prefill_ms: prefill_per_token(f64::from(cached) + f64::from(fresh) / 2.0) * f64::from(fresh) * 1_000.0,
        output,
        decode_ms: decode_per_token(f64::from(input) + f64::from(output) / 2.0) * f64::from(output) * 1_000.0,
    }
}

// what this catches: a fit that does not recover the lines it was fed (a sign or weighting error in
// the running co-moments), or a marginal cost that is not the derivative of the act's seconds.
#[test]
fn the_fit_recovers_known_lines_and_its_marginal_is_the_derivative() {
    let decode = |c: f64| 0.05 + 2e-6 * c;
    let prefill = |c: f64| 0.004 + 1e-7 * c;
    let mut fit = ActTimeFit::default();
    for input in [10_000u32, 20_000, 35_000, 50_000, 75_000] {
        fit.observe(&act(input, 1_000 + input / 10, 400, decode, prefill));
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("five acts over a spread fit") };
    assert!((time.decode.slope - 2e-6).abs() < 1e-12 && (time.decode.intercept - 0.05).abs() < 1e-9, "{time:?}");
    assert!((time.prefill.slope - 1e-7).abs() < 1e-13 && (time.prefill.intercept - 0.004).abs() < 1e-9, "{time:?}");
    assert!((time.fresh.slope - 0.1).abs() < 1e-9 && (time.fresh.intercept - 1_000.0).abs() < 1e-6, "{time:?}");
    assert!(time.seconds_per_token_se(30_000.0) < 1e-9, "exact lines leave no residual: {time:?}");
    for context in [12_000.0, 30_000.0, 70_000.0] {
        let step = 1.0;
        let numeric = (time.seconds(context + step) - time.seconds(context - step)) / (2.0 * step);
        assert!((time.seconds_per_token(context) - numeric).abs() < 1e-9 * numeric.abs().max(1.0), "{context}: {} vs {numeric}", time.seconds_per_token(context));
    }
    // The composed curve reproduces each act's engine seconds where the lines are exact.
    let sample = act(35_000, 4_500, 400, decode, prefill);
    assert!((time.seconds(35_000.0) - (sample.decode_ms + sample.prefill_ms) / 1_000.0).abs() < 1e-6);
}

// what this catches: holding priced with the re-prefill her fresh line grew under whole-view starts (Aiko, the M5,
// 2026-12-13: a held token at ~1 prefill token an act, so her cache collapsed every act). A held token's price is what
// attending to it adds at a fixed append: the derivative of `seconds_prefilling` with the fresh tokens held, far below
// the whole marginal (5x on these lines) when fresh grows with context.
#[test]
fn a_held_token_is_priced_by_attention_never_by_the_re_prefill_its_fresh_line_learned() {
    let decode = |c: f64| 0.05 + 2e-6 * c;
    let prefill = |c: f64| 0.004 + 1e-7 * c;
    let mut fit = ActTimeFit::default();
    for input in [10_000u32, 20_000, 35_000, 50_000, 75_000] {
        fit.observe(&act(input, input / 2, 400, decode, prefill));
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("five acts over a spread fit") };
    let (context, appended) = (30_000.0, 1_500.0);
    let Some(held) = time.seconds_per_held_token(appended) else { panic!("a composed curve prices holding") };
    let step = 1.0;
    let numeric = (time.seconds_prefilling(context + step, appended) - time.seconds_prefilling(context - step, appended)) / (2.0 * step);
    assert!((held - numeric).abs() < 1e-9 * numeric.abs().max(1.0), "{held} vs {numeric}");
    assert!(held < time.seconds_per_token(context), "the whole marginal also carries the re-prefill: {held} vs {}", time.seconds_per_token(context));
}

// what this catches: a price minted from too few acts or from acts all at one context (the slope
// is undetermined there), or a slope inside its own error: unmeasured is a type, never a number.
#[test]
fn too_few_acts_no_spread_or_noise_is_unmeasured() {
    let flat = |_: f64| 0.05;
    let mut fit = ActTimeFit::default();
    fit.observe(&act(10_000, 1_000, 400, flat, flat));
    fit.observe(&act(20_000, 1_000, 400, flat, flat));
    assert_eq!(fit.price(&EngineCost::pooled([&fit])), ContextPrice::Unmeasured, "two acts fit no line with an error");
    let mut same = ActTimeFit::default();
    for _ in 0..5 {
        same.observe(&act(30_000, 1_000, 400, flat, flat));
    }
    assert_eq!(same.price(&EngineCost::pooled([&same])), ContextPrice::Unmeasured, "no spread in context, no slope");
    // Four acts whose seconds wander with no trend in context: a slope inside its own error.
    let mut noisy = ActTimeFit::default();
    for (input, per_token) in [(10_000u32, 0.10), (20_000, 0.05), (30_000, 0.15), (40_000, 0.08)] {
        noisy.observe(&act(input, 1_000, 400, |_| per_token, |_| per_token / 10.0));
    }
    assert_eq!(noisy.price(&EngineCost::pooled([&noisy])), ContextPrice::Unmeasured, "noise is never a price");
}

// what this catches: a fit whose fresh line is still empty (a field added after her acts were
// measured) refusing to price at all, which left her view unpriced and filling the window (Aris,
// the M5, 2026-11-11); priced cold instead, every held token is charged as prefilled.
#[test]
fn an_empty_fresh_line_prices_every_held_token_as_fresh() {
    let decode = |c: f64| 0.05 + 2e-6 * c;
    let prefill = |c: f64| 0.004 + 1e-7 * c;
    let mut fit = ActTimeFit::default();
    for input in [10_000u32, 20_000, 35_000, 50_000, 75_000] {
        fit.observe(&act(input, 1_000 + input / 10, 400, decode, prefill));
    }
    fit.fresh = Moments::default();
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("decode and prefill measured: priced, never unmeasured") };
    assert_eq!(time.fresh_at(30_000.0), 30_000.0, "cold: every held token is fresh");
    assert!(time.seconds_per_token(30_000.0) > 0.0);
}

// what this catches (the M5, 2026-11-11): a fresh line whose cold and warm acts leave its slope
// noise (here falling with context) made the price Unmeasured, so her view went unpriced and filled
// her window; it prices cold instead, every held token charged as prefilled.
#[test]
fn a_fresh_line_that_cannot_decide_prices_cold() {
    let decode = |c: f64| 0.05 + 2e-6 * c;
    let prefill = |c: f64| 0.004 + 1e-7 * c;
    let mut fit = ActTimeFit::default();
    for (input, fresh) in [(10_000u32, 10_000u32), (20_000, 8_000), (35_000, 2_000), (50_000, 1_000), (75_000, 500)] {
        fit.observe(&act(input, fresh, 400, decode, prefill));
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("decode and prefill measured: priced, never unmeasured") };
    assert_eq!(time.fresh_at(30_000.0), 30_000.0, "cold: every held token is fresh");
}

// what this catches (Aris, the M5, 2026-11-11): decode and prefill per-token slopes inside their own
// errors (contention hides the per-token trend) left the price Unmeasured and his view unbounded,
// though his whole act's seconds rose measurably with context. The whole-act curve prices him; it
// is a measurement, never a guess, and a whole act that is noise too stays unmeasured.
#[test]
fn a_measured_whole_act_prices_when_its_parts_are_noise() {
    let flat_decode = |_: f64| 0.06;
    let flat_prefill = |_: f64| 0.008;
    let mut fit = ActTimeFit::default();
    // Output grows with context, so the whole act's seconds do; the per-token lines are flat and
    // her fresh tokens wander.
    for (input, fresh, output) in [(10_000u32, 3_000u32, 200u32), (20_000, 500, 400), (35_000, 2_500, 700), (50_000, 800, 1_000), (75_000, 2_000, 1_500)] {
        fit.observe(&act(input, fresh, output, flat_decode, flat_prefill));
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("a measured whole act prices") };
    assert_eq!(time.curve, Curve::Whole, "{time:?}");
    assert!((time.seconds_per_token(40_000.0) - time.observed.slope).abs() < 1e-12);
    assert!(time.seconds(60_000.0) > time.seconds(20_000.0), "the act costs more holding more");
}

// what this catches (the M5, 2026-11-25: Aris's price held her at 19k of a 66k window): a cold act (a
// restart, a lost cache) read as evidence that holding context brings fresh tokens. It prefills her
// whole prompt whatever she holds; folded into the fresh line it steepened it toward one, so the price
// held her window small. Cold acts still measure what a token costs; they leave the fresh line alone.
#[test]
fn a_cold_act_is_no_evidence_that_context_brings_fresh_tokens() {
    let decode = |c: f64| 0.05 + 2e-6 * c;
    let prefill = |c: f64| 0.004 + 1e-7 * c;
    let mut fit = ActTimeFit::default();
    for input in [10_000u32, 20_000, 35_000, 50_000, 75_000] {
        fit.observe(&act(input, 1_000 + input / 10, 400, decode, prefill));
    }
    for input in [40_000u32, 60_000, 80_000] {
        fit.observe(&act(input, input, 400, decode, prefill)); // cold: nothing resumed
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("eight acts over a spread fit") };
    assert!((time.fresh.slope - 0.1).abs() < 1e-9, "the warm acts' line, untouched by the cold ones: {time:?}");
    assert!((time.prefill.slope - 1e-7).abs() < 1e-12, "cold acts still measure prefill per token: {time:?}");
}

// what this catches: a fit that never forgets (Atlas on the M5, 2026-12-03: priced at 18.7 s an act at 207k tokens while
// her acts there took 74-155 s, every act since her first outweighing the recent ones). After 600 acts at one engine
// speed the engine becomes four times slower per token; within a handful of acts the fit prices the new speed, and a
// fit saved before its lines forgot loads as no price.
#[test]
fn a_fit_follows_the_engine_when_what_an_act_costs_changes() {
    let fast_decode = |c: f64| 0.02 + 1e-7 * c;
    let fast_prefill = |c: f64| 0.001 + 2e-8 * c;
    let slow_decode = |c: f64| 4.0 * fast_decode(c);
    let slow_prefill = |c: f64| 4.0 * fast_prefill(c);
    let contexts = |i: u32| 20_000 + (i * 7_919) % 120_000;
    let mut fit = ActTimeFit::default();
    for i in 0..600 {
        let input = contexts(i);
        fit.observe(&act(input, 1_000 + input / 50, 200, fast_decode, fast_prefill));
    }
    let truth = |input: u32, decode: &dyn Fn(f64) -> f64, prefill: &dyn Fn(f64) -> f64| {
        let sample = act(input, 1_000 + input / 50, 200, decode, prefill);
        (sample.decode_ms + sample.prefill_ms) / 1_000.0
    };
    let ContextPrice::Measured(before) = fit.price(&EngineCost::pooled([&fit])) else { panic!("600 acts over a spread fit") };
    let fast = truth(100_000, &fast_decode, &fast_prefill);
    assert!((before.seconds(100_000.0) - fast).abs() < 0.05 * fast, "it prices the speed it measured: {} vs {fast}", before.seconds(100_000.0));
    for i in 600..612 {
        let input = contexts(i);
        fit.observe(&act(input, 1_000 + input / 50, 200, slow_decode, slow_prefill));
    }
    let ContextPrice::Measured(after) = fit.price(&EngineCost::pooled([&fit])) else { panic!("still measured after the change") };
    let slow = truth(100_000, &slow_decode, &slow_prefill);
    assert!((after.seconds(100_000.0) - slow).abs() < 0.25 * slow, "a dozen acts after the change it prices the new speed: {} vs {slow}", after.seconds(100_000.0));

    // what this catches: her saved fit in the format before its lines forgot (min_x/max_x, no effective/span/recent,
    // no forgets) refused her whole working memory (the M5, 2026-12-03 03:37-05:05Z: no resident thought).
    let line = r#"{"acts":12,"weight":12.0,"mean_x":50000.0,"mean_y":1.0,"sxx":1.0,"sxy":1.0,"syy":1.0,"min_x":1.0,"max_x":2.0}"#;
    let before = format!(r#"{{"decode":{line},"prefill":{line},"fresh":{line},"observed":{line},"acts":12,"output":300.0}}"#);
    let loaded: ActTimeFit = serde_json::from_str(&before).expect("test: a fit saved before its lines forgot loads"); // expect: the assertion itself
    assert_eq!(loaded.price(&EngineCost::pooled([&loaded])), ContextPrice::Unmeasured, "and prices nothing until it refits");

    // A fit saved before its lines forgot (no `forgets`): no price until it refits.
    let mut saved = serde_json::to_value(fit).expect("test: a fit serializes"); // expect: the test's own precondition
    saved.as_object_mut().expect("test: a fit is an object").remove("forgets"); // expect: the test's own precondition
    let old: ActTimeFit = serde_json::from_value(saved).expect("test: an older fit still loads"); // expect: the test's own precondition
    assert_eq!(old.price(&EngineCost::pooled([&old])), ContextPrice::Unmeasured, "a fit that never forgot cannot say how old its acts are");
}

// what this catches (the M5, 2026-12-03 on e370e4f997): a measured range that lags the largest context measured
// (two standard deviations about the mean), so an upward trial held past its top never widened it, and her view
// outgrew the same trial window and turned over every few minutes. Every act's context lies inside what the fit
// says it measured, a trial past the top widens it at once, and a change it forgets pulls its edges in.
#[test]
fn what_a_fit_measured_includes_every_context_it_kept() {
    let decode = |c: f64| 0.02 + 1e-7 * c;
    let prefill = |c: f64| 0.001 + 2e-8 * c;
    let mut fit = ActTimeFit::default();
    for i in 0..40u32 {
        let input = 12_000 + i * 500; // growing, as her view does: 12,000..31,500
        fit.observe(&act(input, 1_000, 200, decode, prefill));
    }
    let ContextPrice::Measured(time) = fit.price(&EngineCost::pooled([&fit])) else { panic!("40 acts over a spread fit") };
    assert!(time.measured().1 >= 31_500, "the top is the largest context it measured: {:?}", time.measured());
    assert!(time.measured().0 <= 12_500, "the bottom reaches its smallest: {:?}", time.measured());
    fit.observe(&act(37_500, 1_000, 200, decode, prefill)); // one upward trial
    let ContextPrice::Measured(tried) = fit.price(&EngineCost::pooled([&fit])) else { panic!("still measured") };
    assert!(tried.measured().1 >= 37_500, "one trial widens the top to it: {:?}", tried.measured());
    // the engine becomes 4x slower: its surprise forgets, and its old edges age toward the recent acts
    for _ in 0..12 {
        fit.observe(&act(36_000, 1_000, 200, |c| 4.0 * decode(c), |c| 4.0 * prefill(c)));
    }
    let ContextPrice::Measured(after) = fit.price(&EngineCost::pooled([&fit])) else { panic!("still measured after the change") };
    assert!(after.measured().0 > tried.measured().0, "what it forgot no longer counts as measured: {:?} -> {:?}", tried.measured(), after.measured());
}

// what this catches: a mind priced only from the contexts she held (Aiko, the M5, 2026-12-16: 322 acts on Qwen4 all
// between 276k and 386k tokens, slopes inside their own error, never priced, so her view never collapsed), while the
// engine serving her was measured across minds. The engine's cost per held token is the pool of every mind's acts on
// it; her own narrow acts alone price nothing.
#[test]
fn a_mind_measured_over_a_narrow_context_is_priced_by_the_engine_every_mind_measured() {
    let decode = |c: f64| 0.02 + 1e-7 * c;
    let prefill = |c: f64| 0.002 + 1e-8 * c;
    // Her acts: a narrow band where contention, not context, moves her seconds.
    let mut narrow = ActTimeFit::default();
    for (input, wobble) in [(280_000u32, 1.30), (300_000, 0.80), (320_000, 1.25), (340_000, 0.85), (360_000, 1.20), (380_000, 0.82)] {
        narrow.observe(&act(input, input / 10, 400, |c| decode(c) * wobble, |c| prefill(c) * wobble));
    }
    assert_eq!(narrow.price(&EngineCost::pooled([&narrow])), ContextPrice::Unmeasured, "alone, her band is noise");
    // Another mind on the same engine, across a wide band.
    let mut wide = ActTimeFit::default();
    for input in [40_000u32, 90_000, 150_000, 220_000, 300_000, 360_000] {
        wide.observe(&act(input, input / 10, 400, decode, prefill));
    }
    let engine = EngineCost::pooled([&narrow, &wide]);
    let ContextPrice::Measured(time) = narrow.price(&engine) else { panic!("the engine's pooled cost prices her") };
    assert!(time.decode.slope > time.decode.slope_se && time.prefill.slope > time.prefill.slope_se, "{time:?}");
    let ContextPrice::Measured(reordered) = narrow.price(&EngineCost::pooled([&wide, &narrow])) else { panic!("either order prices") };
    assert!((time.decode.slope - reordered.decode.slope).abs() <= 1e-9 * time.decode.slope.abs(), "pooling is order-free");
}
