//! The lane's shares and wait bounds, by stride through the one decider serving uses (moved from the deleted
//! `Slicer`'s own tests, 2026-11-28: the same invariants, now on the decision code serving runs).

use std::num::{NonZeroU32, NonZeroU64};
use std::time::Duration;

use crate::component::{Need, Urgency};
use crate::frame::device::Unified;
use crate::slice::sim::{simulate, steer, Day, MindLoad, Report, Workload};

const M5: Unified = Unified::M5_AT_64K;
/// The engine's measured step and switch on the M5 (20 ms, 26 ms).
const STEP: Duration = Duration::from_millis(20);
const SWITCH: Duration = Duration::from_millis(26);
const BOUND: Duration = Duration::from_secs(1);

fn need(urgency: Urgency) -> Need {
    Need { urgency, waiting: 0 }
}

/// A mind decoding without end from `starts`.
fn decoding(mind: char, urgency: Urgency, starts: Duration) -> MindLoad<char> {
    MindLoad { mind, need: need(urgency), changes: Vec::new(), step: STEP, turn: u64::MAX, rest: Duration::ZERO, starts, prompt: 0, kv: 0 }
}

fn load(minds: Vec<MindLoad<char>>) -> Workload<char> {
    Workload { minds, switch: SWITCH, chunk: NonZeroU64::MIN, width: NonZeroU32::MIN }
}

fn day(load: &Workload<char>, seconds: u64) -> Report<char> {
    simulate(&mut steer(), load, Day { device: &M5, capacity: NonZeroU64::MAX, algorithm: "baseline", length: Duration::from_secs(seconds) }).0
}

// what this catches: one mind holding the engine for a whole turn while equals wait (the decode permit held per
// generation, 2026-11-22). Equal needs alternate: the engine splits evenly and every mind's next step comes inside
// the bound.
#[test]
fn equal_minds_take_turns_inside_the_bound() {
    let report = day(&load(['a', 'b', 'c'].map(|m| decoding(m, Urgency::Want, Duration::ZERO)).to_vec()), 60);
    for mind in ['a', 'b', 'c'] {
        assert!((report.share[&mind] - 1.0 / 3.0).abs() < 0.02, "{mind} got {:.3} of the engine", report.share[&mind]);
    }
    assert!(report.worst().is_none_or(|w| w <= BOUND), "a mind waited {:?}", report.worst());
    assert!(report.switches > 50, "they alternated ({} switches), nobody held a turn", report.switches);
}

// what this catches: shares fixed at admission instead of following the need each mind publishes. Within one
// urgency, a mind with an input waiting in her intake has twice the weight, so about twice the engine, and the
// lighter mind still steps inside her bound. (Across urgencies the envelope offers only the most urgent class present,
// so stride gives no proportional share there: Codex's review, 2026-11-28.)
#[test]
fn waiting_input_moves_the_share_and_the_lighter_mind_still_runs_inside_her_bound() {
    let mut pressed = decoding('b', Urgency::Want, Duration::ZERO);
    pressed.need.waiting = 1;
    let report = day(&load(vec![decoding('a', Urgency::Want, Duration::ZERO), pressed]), 60);
    let ratio = report.share[&'b'] / report.share[&'a'];
    assert!((ratio - 2.0).abs() < 0.25, "one input waiting got {ratio:.2}x");
    assert!(report.worst_wait.get(&'a').is_some_and(|w| *w <= BOUND), "a waited {:?}", report.worst_wait.get(&'a'));
}

// what this catches: a mind that slept banking credit and locking the others out on waking. b arrives a minute in;
// she starts at the floor of those present, so a keeps running inside the bound.
#[test]
fn a_waking_mind_banks_no_credit() {
    let report = day(&load(vec![decoding('a', Urgency::Want, Duration::ZERO), decoding('b', Urgency::Want, Duration::from_secs(60))]), 70);
    assert!(report.worst_wait.get(&'a').is_some_and(|w| *w <= BOUND), "a waited {:?}", report.worst_wait.get(&'a'));
    assert!(report.share[&'b'] > 0.0);
}
