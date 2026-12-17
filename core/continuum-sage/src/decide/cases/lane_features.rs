//! The lane as a [`Featured`] use case, so any stock linear learner can choose its steps: what each
//! candidate action looks like, and what its outcome physically measured.
//! hot-path: the lane decides at every Core step.
//!
//! What the lane serves is turns finished soon, under every mind's wait bound. Finishing the mind
//! with the least work left first (shortest remaining processing time) is what minimizes the mean
//! time to finish, so the value is the share of the stepped mind's remaining phase finished per
//! second of the Core. Each action is anchored at that rate as her history predicts it, a switch's
//! time in it, and the learner learns how far the prediction holds ([`Anchor`]). The M5 on
//! 2026-11-25 (19:24Z, build 82750a4e27) showed why: valued only by the Core's transition time, which
//! a pointer swap makes about 1 ms, switching looked free and lowered the worst wait, so the learner
//! rotated minds every step (25 to 378 switches a turn) and turn p50 rose to 117 s.
//!
//! Every other feature is a time against a wait bound (so about one, whatever the chip), or an
//! indicator. An unmeasured time is a cost the lane has not seen yet, so it reads as none; the
//! learner's uncertainty about the action carries what is unknown.

use std::fmt::Debug;
use std::time::Duration;

use super::super::linear_ucb::{Anchor, Featured};
use super::lane::{Action, Lane, Mind, Outcome, Phase, Situation, SLOTS};

/// The features: bias; continuing, with her step, the most pressed waiter's pressure, and whether she
/// prefills; switching, with the target's switch cost, wait, step and prefill, and the pressure left
/// on the others; batching. The finishing rate is the anchor, never a feature: added to the others, a
/// waiter's pressure outweighed it and continuing was priced below zero (the 5090, 2026-12-17: 494 of 599
/// chosen switches, each measured worse than the step before it, the Core half spent moving KV).
pub const FEATURES: usize = 12;

/// The targets: the share of the stepped mind's remaining phase finished per second of the Core
/// (maximized), and the worst wait against its bound (kept at or under one).
pub const TARGETS: usize = 2;

/// Her remaining phase finished per second by this step, as her history predicts it: the chunk this
/// step would move (`lane::step_tokens`, a decode step one token) as a share of what she has left,
/// over its time (her fixed part a step, when measured, plus the chunk at her time a token). Without the
/// fixed part and the chunk the prediction was a per-token rate that a chunk's fixed cost made wrong
/// (relative error 1.6 to 2.1 in the simulation once a chunk paid 12 ms). `entry` is what bringing her in
/// takes first: nothing for the mind on the Core. 0 when unpredicted.
fn finishing<K: Copy + PartialEq>(situation: &Situation<K>, mind: &Mind<K>, entry: Duration) -> f64 {
    // nothing left, or nothing measured, finishes nothing
    let (Some(left), Some(per_token)) = (mind.remaining.measured().and_then(std::num::NonZeroU64::new), mind.step.measured()) else { return 0.0 };
    let chunk = match mind.phase {
        Phase::Prefill { .. } => super::lane::step_tokens(situation, mind, left, super::super::calibration::Margin::None),
        Phase::Decode => 1,
    };
    let time = entry + mind.overhead.value() + per_token.mul_f64(chunk as f64);
    if time.is_zero() { 0.0 } else { (chunk as f64 / left.get() as f64) / time.as_secs_f64() }
}

fn against(time: Duration, bound: Duration) -> f64 {
    time.as_secs_f64() / bound.as_secs_f64()
}


fn pressure<K>(mind: &Mind<K>) -> f64 {
    against(mind.waited, mind.scale())
}

fn prefilling<K>(mind: &Mind<K>) -> f64 {
    f64::from(u8::from(matches!(mind.phase, Phase::Prefill { .. })))
}

impl<K: Copy + Debug + PartialEq + Send + 'static> Featured<FEATURES, TARGETS> for Lane<K> {
    fn features(situation: &Situation<K>, action: Action) -> [f64; FEATURES] {
        let ready = &situation.ready[..situation.ready.len().min(SLOTS)];
        let pressed = ready.iter().max_by(|a, b| pressure(a).total_cmp(&pressure(b)));
        let mut x = [0.0; FEATURES];
        x[0] = 1.0;
        match action {
            Action::Continue => {
                x[1] = 1.0;
                if let (Some(running), Some(waiter)) = (&situation.running, pressed) {
                    x[2] = against(running.step.value(), waiter.scale());
                    x[3] = pressure(waiter);
                    x[4] = prefilling(running);
                }
            }
            Action::Switch(slot) => {
                if let Some(target) = ready.get(usize::from(slot)) {
                    x[5] = 1.0;
                    x[6] = against(target.switch_in.value(), target.scale());
                    x[7] = pressure(target);
                    x[8] = against(target.step.value(), target.scale());
                    x[9] = prefilling(target);
                    x[10] = ready.iter().enumerate().filter(|(other, _)| *other != usize::from(slot)).map(|(_, mind)| pressure(mind)).fold(0.0, f64::max);
                }
            }
            Action::Batch(_) => x[11] = 1.0,
            Action::Idle => {}
        }
        x
    }

    /// Her finishing rate. A batch steps the running mind too, so it is anchored at hers.
    fn anchor(situation: &Situation<K>, action: Action) -> Anchor {
        let continuing = || situation.running.as_ref().map(|running| finishing(situation, running, Duration::ZERO));
        let rate = match action {
            Action::Continue | Action::Batch(_) => continuing(),
            Action::Switch(slot) => situation.ready.get(usize::from(slot)).map(|target| finishing(situation, target, target.switch_in.value())),
            Action::Idle => None,
        };
        match rate {
            Some(rate) => Anchor::Rate(rate),
            None => Anchor::Rate(0.0), // no mind steps, so nothing is finished
        }
    }

    fn measured(outcome: &Outcome) -> Option<[f64; TARGETS]> {
        let engine = outcome.engine.as_secs_f64();
        let served = outcome.served.value()?;
        (engine > 0.0).then(|| [served / engine, outcome.waited.share()])
    }
}
