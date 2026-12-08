//! The lane over a background backlog that stops growing (Codex on the M5, 2026-12-02 11:48-12:53Z: one act of Aiko's
//! held the Core 65 min, five dream minds ready the whole time, every decision `forced Continue`). It runs the live
//! code: `Lane::envelope`, `History::background` (the class's owed rule), `NeedFirst` where the gate lets a policy
//! choose, `step_tokens` for prefill chunks and the M5's measured `Unified` device for every step's price. The minds are
//! the six of that window's decision log, at their recorded step times; each dream's decode remainder (900 tokens) is
//! the distillation size the same node logged (`dream.distill.room max_tokens=907`), an assumption the output names.
//!
//! Arms: the live rule at batch width 1 and 4, and two candidates wrapped around its gate, never edits of it:
//! `aged`, the class owed once its backlog has stood (never emptied) as long as that backlog's predicted Core time, until it empties (a
//! response ratio of two: no constant tuned, the point where waiting costs her as much as the work itself), and `ride`,
//! a decoding dream admitted into the running act's decode step when width allows, priced by the device so the act's
//! slowdown is measured, not assumed. Per waiter: when its first decoded token landed and when it finished; for the
//! act: tokens decoded and wall time per token. `cargo run -p continuum-sage --example lane_backlog`.

use std::time::Duration;

use continuum_sage::component::Urgency;
use continuum_sage::decide::cases::lane::{self, Action, Lane, Mind, NeedFirst, Phase, Situation};
use continuum_sage::decide::cases::lane_history::{LaneHistory, Views};
use continuum_sage::decide::{Gate, Margin, Measured, Policy, UseCase};
use continuum_sage::frame::device::{Composed, Device, Unified};

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn us(n: u64) -> Duration {
    Duration::from_micros(n)
}

/// One mind as the replay holds it.
#[derive(Clone)]
struct Load {
    name: &'static str,
    foreground: bool,
    /// Prompt tokens still to prefill, then tokens still to decode.
    prefill: u64,
    decode: u64,
    /// Decode step; prefill's fixed part and time a token.
    step: Duration,
    fixed: Duration,
    per_token: Duration,
    switch_in: Duration,
    /// When she last stepped (or arrived), her first decoded token, and when she finished.
    last: Duration,
    first: Option<Duration>,
    done: Option<Duration>,
    decoded: u64,
}

impl Load {
    fn act(decode: u64) -> Self {
        Self { name: "aiko-act", foreground: true, prefill: 0, decode, step: us(55_103), fixed: Duration::ZERO, per_token: Duration::ZERO, switch_in: ms(1), last: Duration::ZERO, first: None, done: None, decoded: 0 }
    }

    fn dream(name: &'static str, step: Duration, switch_in: Duration) -> Self {
        Self { name, foreground: false, prefill: 0, decode: 900, step, fixed: Duration::ZERO, per_token: Duration::ZERO, switch_in, last: Duration::ZERO, first: None, done: None, decoded: 0 }
    }

    /// A dream still reading `prefill` prompt tokens, each chunk costing `chunk` (its fixed part and its time a token).
    fn prefilling(name: &'static str, prefill: u64, chunk: (Duration, Duration), switch_in: Duration) -> Self {
        let (fixed, per_token) = chunk;
        Self { prefill, fixed, per_token, ..Self::dream(name, us(22_000), switch_in) }
    }

    fn mind(&self, at: Duration) -> Mind<usize> {
        let (phase, step, overhead, remaining) = if self.prefill > 0 {
            (Phase::Prefill { remaining: self.prefill, at: 0 }, self.per_token, Measured::Value(self.fixed), self.prefill)
        } else {
            (Phase::Decode, self.step, Measured::Unmeasured, self.decode)
        };
        Mind {
            mind: 0,
            urgency: if self.foreground { Urgency::Want } else { Urgency::Content },
            waited: at.saturating_sub(self.last),
            deadline: self.foreground.then(Urgency::act_bound),
            phase,
            kv_bytes: Measured::Unmeasured,
            cold_bytes: Measured::Unmeasured,
            remaining: Measured::Value(remaining),
            step: Measured::Value(step),
            switch_in: Measured::Value(self.switch_in),
            on_core: Measured::Unmeasured,
            overhead,
            depth: Measured::Unmeasured,
            prefix_hit: Measured::Unmeasured,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Rule {
    Live,
    Aged,
}

struct Arm {
    label: &'static str,
    /// The dreams' remainder as the M5 recorded it (`0 left`: the median-less-decoded prediction once past it), or as
    /// the lane's history now predicts it (her longer turns, or as long again).
    recorded: bool,
    rule: Rule,
    ride: bool,
    width: u32,
}

fn run(arm: &Arm, mut loads: Vec<Load>, horizon: Duration, ago: Duration) -> Vec<Load> {
    let device = Unified::M5_AT_64K;
    let mut history: LaneHistory<usize> = LaneHistory::new(Views::default());
    // The time before: the same backlog standing, nothing served, nothing new arriving (one decision a step at her
    // 55 ms, the M5's 550,608 over 65 min), so the class's rates are what a standing queue leaves them.
    let standing = backlog_of(&situation_of(arm, &loads, Some(0), Duration::ZERO));
    for _ in 0..(ago.as_millis() / 55) {
        history.background(standing, Duration::ZERO);
    }
    let mut running: Option<usize> = Some(0);
    let mut at = Duration::ZERO;
    let mut standing_since = Some(Duration::ZERO);
    let mut served_background = Duration::ZERO;
    while at < horizon && loads.iter().any(|l| l.done.is_none()) {
        // the situation in slot order: `ready[slot]` is `order[slot]`
        let order: Vec<usize> = (0..loads.len()).filter(|&i| loads[i].done.is_none() && Some(i) != running).collect();
        let mut situation = situation_of(arm, &loads, running, at);
        let backlog = backlog_of(&situation);
        let live_owed = history.background(backlog, std::mem::take(&mut served_background));
        // the class's age: how long its backlog has stood without emptying (the 65 min before count: it stood then)
        if backlog.is_zero() {
            standing_since = None;
        }
        let age = at.saturating_sub(*standing_since.get_or_insert(at)) + ago;
        situation.background_owed = match arm.rule {
            Rule::Live => live_owed,
            Rule::Aged => live_owed || (!backlog.is_zero() && age >= backlog),
        };
        let mut admissible = Vec::new();
        let mut action = match Lane::<usize>::envelope(&situation, &mut admissible) {
            Gate::Forced(action) => action,
            Gate::Choose => admissible[NeedFirst.choose(&situation, &admissible).index],
            Gate::Defer(_) => Action::Idle,
        };
        // `ride`: a forced Continue of a decoding act takes the decoding dreams beside her, as many as the width holds
        if arm.ride && action == Action::Continue && running.is_some_and(|i| loads[i].foreground && loads[i].prefill == 0) {
            let mask = situation.ready.iter().enumerate().filter(|(_, m)| matches!(m.phase, Phase::Decode)).take(arm.width.saturating_sub(1) as usize).fold(0, |mask, (slot, _)| mask | (1 << slot));
            if mask != 0 {
                action = Action::Batch(mask);
            }
        }
        let (stepped, took): (Vec<usize>, Duration) = match action {
            Action::Idle => break,
            Action::Continue => (running.into_iter().collect(), Duration::ZERO),
            Action::Switch(slot) => {
                let next = order[slot as usize];
                let switch = loads[next].switch_in;
                running = Some(next);
                (vec![next], switch)
            }
            Action::Batch(mask) => (running.into_iter().chain(order.iter().enumerate().filter(|(slot, _)| mask & (1 << slot) != 0).map(|(_, &i)| i)).collect(), Duration::ZERO),
        };
        // a prefill step moves her prompt, no decoded token: her first token is the decode step after it
        let prefilled = match stepped.as_slice() {
            [one] if loads[*one].prefill > 0 => Some(*one),
            _ => None,
        };
        let took = took
            + match stepped.as_slice() {
                [one] if prefilled == Some(*one) => {
                    let mind = Mind { mind: *one, ..loads[*one].mind(at) };
                    let tokens = lane::step_tokens(&situation, &mind, std::num::NonZeroU64::MIN.saturating_add(4_095), Margin::None).min(loads[*one].prefill);
                    loads[*one].prefill -= tokens;
                    loads[*one].fixed + loads[*one].per_token.mul_f64(tokens as f64)
                }
                rows => device.decode(Composed::of(rows.iter().map(|&i| loads[i].step))),
            };
        at += took;
        for &i in &stepped {
            let load = &mut loads[i];
            if prefilled != Some(i) {
                load.decode = load.decode.saturating_sub(1);
                load.decoded += 1;
                load.first.get_or_insert(at);
            }
            load.last = at;
            if load.prefill == 0 && load.decode == 0 {
                load.done = Some(at);
                if running == Some(i) {
                    running = None;
                }
            }
            if !load.foreground {
                served_background += took;
            }
        }
    }
    loads
}

/// What the lane sees now, in slot order: `ready[slot]` is the `slot`-th unfinished mind that is not running.
fn situation_of(arm: &Arm, loads: &[Load], running: Option<usize>, at: Duration) -> Situation<usize> {
    let seen = |i: usize| {
        let mut mind = Mind { mind: i, ..loads[i].mind(at) };
        if arm.recorded && !loads[i].foreground && loads[i].prefill == 0 {
            mind.remaining = Measured::Value(0);
        }
        mind
    };
    Situation {
        running: running.map(seen),
        ready: (0..loads.len()).filter(|&i| loads[i].done.is_none() && Some(i) != running).map(seen).collect(),
        batch_width: arm.width,
        background_owed: false,
    }
}

/// The background class's backlog as the driver sums it: each unbounded mind's predicted remainder at her step.
fn backlog_of(situation: &Situation<usize>) -> Duration {
    situation.running.iter().chain(situation.ready.iter()).filter(|m| m.deadline.is_none()).filter_map(|m| m.remaining.value().zip(m.step.value()).map(|(left, step)| step.mul_f64(left as f64))).sum()
}

fn minds(act: u64) -> Vec<Load> {
    vec![
        Load::act(act),
        Load::dream("2238b5f6", us(23_603), ms(2)),
        Load::dream("5085a24c", us(22_840), ms(5)),
        Load::dream("594505ef", us(21_337), ms(5)),
        Load::prefilling("471d5c58", 3_347, (ms(82), us(601)), ms(7)),
        Load::prefilling("2e8b365d", 11, (ms(167), us(2_661)), ms(7)),
    ]
}

fn main() {
    let arms = [
        Arm { label: "M5 recorded w1", recorded: true, rule: Rule::Live, ride: false, width: 1 },
        Arm { label: "M5 recorded w4", recorded: true, rule: Rule::Live, ride: false, width: 4 },
        Arm { label: "remainder w1", recorded: false, rule: Rule::Live, ride: false, width: 1 },
        Arm { label: "remainder w4", recorded: false, rule: Rule::Live, ride: false, width: 4 },
        Arm { label: "aged w1", recorded: true, rule: Rule::Aged, ride: false, width: 1 },
        Arm { label: "rem+aged w1", recorded: false, rule: Rule::Aged, ride: false, width: 1 },
        Arm { label: "rem+aged w4", recorded: false, rule: Rule::Aged, ride: false, width: 4 },
        Arm { label: "rem+ride w4", recorded: false, rule: Rule::Live, ride: true, width: 4 },
    ];
    let horizon = Duration::from_secs(20 * 60);
    let cases = [
        ("the M5 at 12:53Z: a runaway act (100k tokens), the dreams already waiting 65 min", 100_000, 65 * 60),
        ("a runaway act, the dreams arriving with it", 100_000, 0),
        ("an ordinary act (600 tokens), the dreams arriving with it", 600, 0),
    ];
    for (case, act, ago) in cases {
        println!("== {case}; 20 min horizon; dreams decode 900 tokens each (assumed, from dream.distill.room 907)");
        for arm in &arms {
            let loads = run(arm, minds(act), horizon, Duration::from_secs(ago));
            let fg = &loads[0];
            let fg_wall = fg.done.unwrap_or(horizon);
            let per_token = fg_wall.as_secs_f64() * 1e3 / fg.decoded.max(1) as f64;
            let dreams: Vec<String> = loads[1..]
                .iter()
                .map(|l| format!("{} first {} done {}", &l.name[..4], secs(l.first), secs(l.done)))
                .collect();
            println!("  {:<15} act {:>6} tok, {:>6.1} ms/tok wall{} | {}", arm.label, fg.decoded, per_token, fg.done.map_or(String::new(), |d| format!(", done {:.0} s", d.as_secs_f64())), dreams.join(" | "));
        }
    }
}

fn secs(at: Option<Duration>) -> String {
    at.map_or("never".into(), |at| format!("{:.0}s", at.as_secs_f64()))
}
