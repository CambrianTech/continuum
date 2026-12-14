//! A replay world for the lane (`--world`), driven by a node's own record (Joel, 2026-12-02: "take in data to design
//! algorithms around and try it out till it matches desired outcome"). The lane deciding is the live code
//! (`LaneCore`: the algorithm by name, its history, the chunk race and its calibration); the world it decides against
//! is the record:
//! - the work: each mind's turns as recorded (her prompt's tokens and depth, her decoded tokens), each arriving when it
//!   did in the record, or when her previous turn ends if that is later (chained think times drifted 30 min);
//! - the costs, measured on this node: each mind's prefill chunk over her whole history (`ChunkFit` over the lane's
//!   decision window), each step's fixed part and a switch's cost beyond the step it forces over the whole situation
//!   (`fits::switch_cost`), her decode step as recorded, and a batch step at its width as recorded.
//! The incumbent is replayed first: its numbers here are compared with the live record before any candidate is judged
//! (Codex: "compare simulated incumbent to these before comparing policies").

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::time::Duration;

use continuum_capture::decision_frames::RecordedVerdict;
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::Urgency;
use continuum_sage::decide::capture::{Boundary, Side};
use continuum_sage::decide::cases::lane::{self, Action, Mind, Phase, Seen};
use continuum_sage::decide::cases::lane_core::{Closed, LaneCore};
use continuum_sage::decide::cases::lane_history::Observation;
use continuum_sage::decide::cases::chunk;
use continuum_sage::decide::{ChunkCurve, Chunk, ChunkFit, Decider, Fraction, Measured};

use super::Window;

/// One recorded turn of one mind.
#[derive(Debug, Clone, Copy)]
struct Turn {
    prompt: u64,
    /// Where her prefill starts: what she reused.
    at: u64,
    decode: u64,
    urgency: Urgency,
    /// When she was ready in the record, since its origin.
    ready_at: Duration,
}

/// Each mind's recorded turns and costs.
struct Recorded {
    turns: HashMap<PersonaId, Vec<Turn>>,
    chunk: HashMap<PersonaId, ChunkFit>,
    /// Each mind's prefill steps by their size's range (`ChunkCurve`): what a step of hers costs here.
    curve: HashMap<PersonaId, ChunkCurve>,
    /// Every mind's, for a mind with too few of her own.
    node_curve: ChunkCurve,
    decode: HashMap<PersonaId, Duration>,
    /// Each mind's decode steps as recorded, in order: replayed in turn, so their tail (a median prices 36.6 ms where
    /// the record's mean is 47.2 ms on the M5) and the node's state at each time come with them.
    decode_steps: HashMap<PersonaId, Vec<Duration>>,
    /// Core time the record shows between steps that was no step's (idle, or a learning job), at when it began.
    gaps: Vec<(Duration, Duration)>,
    /// A batch step's engine time by width, the node's median.
    batch: HashMap<u32, Duration>,
    /// Each mind's switch transfers as recorded, in order: whatever tier she came back from (a pointer on unified
    /// memory, a DMA from pinned RAM, a read from flash), on this node's hardware. Replayed in turn, never a constant.
    switch_in: HashMap<PersonaId, Vec<Duration>>,
    /// How the node ran against its whole-record costs over time (heat, contention, whatever was there): from each
    /// recorded window's start (since the record's), the median of its steps' actual over predicted engine time.
    /// A step in the world costs its fitted cost times the drift of the window it falls in.
    drift: Vec<(Duration, f64)>,
    /// Her first decode step's extra after a switch, by her depth (`first_step.rs`).
    first_step: Option<super::first_step::FirstStep>,
}

/// Each window's drift: its steps' engine time over what the whole-record fits predict for them, the median.
fn drift(windows: &[&Window], chunk: &HashMap<PersonaId, ChunkFit>, decode: &HashMap<PersonaId, Duration>) -> Vec<(Duration, f64)> {
    let Some(first) = windows.first().map(|w| w.head.from) else { return Vec::new() };
    let mut out = Vec::with_capacity(windows.len());
    for window in windows {
        let mut issued = HashMap::new();
        let mut ratios = Vec::new();
        for (_, event) in window.events.iter() {
            match event.boundary() {
                Side::Issued(issue) => {
                    issued.insert(event.key(), issue);
                }
                Side::Terminal(outcome) => {
                    let Some(issue) = issued.get(&event.key()) else { continue };
                    let Some(mind) = super::stepped(issue) else { continue };
                    let Measured::Value(tokens) = outcome.tokens else { continue };
                    let took = outcome.engine.saturating_sub(outcome.switching).as_secs_f64();
                    let predicted = match mind.phase {
                        Phase::Prefill { at, .. } if tokens > 0 => match chunk.get(&mind.mind).map(ChunkFit::fit) {
                            Some(Measured::Value(cost)) => cost.fixed + tokens as f64 * (cost.per_token + cost.depth * (at as f64 + tokens as f64 / 2.0)),
                            _ => continue,
                        },
                        Phase::Decode => match decode.get(&mind.mind) {
                            Some(step) => step.as_secs_f64(),
                            None => continue,
                        },
                        Phase::Prefill { .. } => continue,
                    };
                    if predicted > 0.0 && took > 0.0 {
                        ratios.push(took / predicted);
                    }
                }
            }
        }
        if let Some(ratio) = median(&ratios) {
            out.push((window.head.from.saturating_sub(first), ratio));
        }
    }
    out
}

impl Recorded {
    /// The drift at `at` in the world's time: the last recorded window begun by then (1 before any).
    fn drift_at(&self, at: Duration) -> f64 {
        self.drift.iter().take_while(|(from, _)| *from <= at).last().map_or(1.0, |&(_, ratio)| ratio) // map_or: before the first window, the fits as they are
    }
}

/// A decode step past this many times her own median carries time that was not her step.
const OUTSIDE: f64 = 16.0;

/// `total` over `count`, `None` when nothing was counted: an empty record has no average, never a zero.
fn per(total: u64, count: u64) -> Option<f64> {
    match count {
        0 => None,
        count => Some(total as f64 / count as f64),
    }
}

/// A measurement for a report line to `places` decimals, or "none" when the record holds none.
fn shown(value: Option<f64>, places: usize) -> String {
    match value {
        Some(value) => format!("{value:.places$}"),
        None => "none".to_owned(),
    }
}

/// A record's hour-by-hour offered count as report cells, `a/nk`.
fn by_hour(hourly: &[(u64, u64)]) -> Vec<String> {
    hourly.iter().map(|&(a, n)| format!("{}/{}k", shown(per(a, n), 1), n / 1000)).collect()
}

fn median(values: &[f64]) -> Option<f64> {
    let mut values = values.to_vec();
    values.sort_by(f64::total_cmp);
    values.get(values.len() / 2).copied()
}

/// Read the work and its costs from the record: issues in time order, each mind's turns from her phases, her costs from
/// her steps.
fn record(windows: &[&Window]) -> Recorded {
    #[derive(Default)]
    struct Open {
        turn: Option<(Turn, f64)>,
        last_remaining: u64,
        last_seen: f64,
    }
    let mut open: HashMap<PersonaId, Open> = HashMap::new();
    let mut turns: HashMap<PersonaId, Vec<Turn>> = HashMap::new();
    let mut chunk: HashMap<PersonaId, ChunkFit> = HashMap::new();
    let mut curve: HashMap<PersonaId, ChunkCurve> = HashMap::new();
    let mut node_curve = ChunkCurve::new(Fraction::reciprocal(lane::DECISIONS));
    let mut decode: HashMap<PersonaId, Vec<f64>> = HashMap::new();
    let mut batch: HashMap<u32, Vec<f64>> = HashMap::new();
    let mut switch_in: HashMap<PersonaId, Vec<Duration>> = HashMap::new();
    let mut origin: Option<f64> = None;
    // each turn's latency with whether it was bounded: the world reports bounded turns and dreams apart, so does this
    let mut latencies: Vec<(bool, f64)> = Vec::new();
    let mut last_issue = 0.0f64;
    let mut decode_at: Vec<(Duration, PersonaId, f64)> = Vec::new();
    // decode steps a switch brought her into: priced by `first_step`, never replayed as her held steps
    let mut switched_decode: Vec<super::first_step::Switched> = Vec::new();
    // every recorded prefill chunk, to price back through the fitted curves: the incumbent check's first line
    let mut chunks_seen: Vec<(PersonaId, u64, u64, f64)> = Vec::new();
    let mut empty_switches = 0u64;
    let (mut present_sum, mut issues) = (0u64, 0u64);
    let mut hourly: Vec<(u64, u64)> = Vec::new();
    let (mut engine_all, mut engine_decode, mut engine_prefill) = (0.0f64, 0.0f64, 0.0f64);
    let (mut prefill_steps, mut prefill_moved, mut decode_steps, mut forced, mut chosen, mut forced_switch) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let mut swaps: u64 = 0;
    for window in windows {
        let mut issued: HashMap<continuum_sage::decide::capture::Key, (f64, &continuum_capture::decision_frames::RecordedIssue<lane::Situation<PersonaId>, Action>)> = HashMap::new();
        for (at, event) in window.events.iter() {
            let t = at.since_origin().as_secs_f64();
            origin.get_or_insert(t);
            match event.boundary() {
                Side::Issued(issue) => {
                    last_issue = t;
                    present_sum += (issue.situation.ready.len() + usize::from(issue.situation.running.is_some())) as u64;
                    let hour = ((t - origin.unwrap_or(t)) / 3600.0) as usize; // unwrap_or: origin is set above
                    if hourly.len() <= hour { hourly.resize(hour + 1, (0, 0)); }
                    hourly[hour].0 += (issue.situation.ready.len() + usize::from(issue.situation.running.is_some())) as u64;
                    hourly[hour].1 += 1;
                    issues += 1;
                    issued.insert(event.key(), (t, issue));
                    let situation = &issue.situation;
                    let present: Vec<&Mind<PersonaId>> = situation.running.iter().chain(situation.ready.iter()).collect();
                    for mind in &present {
                        let entry = open.entry(mind.mind).or_default();
                        let remaining = match mind.phase {
                            Phase::Prefill { remaining, .. } => remaining,
                            Phase::Decode => 0,
                        };
                        // a new turn: first sight after her last ended, or a prompt larger than what she had left
                        let new_turn = entry.turn.is_none() || (remaining > entry.last_remaining && matches!(mind.phase, Phase::Prefill { .. }));
                        if new_turn {
                            if let Some((done, began)) = entry.turn.take() {
                                turns.entry(mind.mind).or_default().push(done);

                                latencies.push((done.urgency.wait_bound().is_some(), entry.last_seen - began));
                            }
                            let ready_at = t - mind.waited.as_secs_f64();
                            // her work is what her steps move (her prompt past what she reused, known only once she resumes)
                            entry.turn = Some((Turn { prompt: 0, at: 0, decode: 0, urgency: mind.urgency, ready_at: Duration::from_secs_f64((ready_at - origin.unwrap_or(ready_at)).max(0.0)) }, ready_at)); // unwrap_or: origin is set above
                        }
                        entry.last_remaining = remaining;
                        entry.last_seen = t;
                    }
                }
                Side::Terminal(outcome) => {
                    let Some((_, issue)) = issued.get(&event.key()) else { continue };
                    let took = outcome.engine.saturating_sub(outcome.switching);
                    engine_all += outcome.engine.as_secs_f64();
                    if let Some(mind) = super::stepped(issue) {
                        match mind.phase {
                            Phase::Decode => engine_decode += outcome.engine.as_secs_f64(),
                            Phase::Prefill { .. } => engine_prefill += outcome.engine.as_secs_f64(),
                        }
                    }
                    match &issue.verdict {
                        RecordedVerdict::Forced(action) => {
                            forced += 1;
                            forced_switch += u64::from(matches!(action, Action::Switch(_)));
                        }
                        RecordedVerdict::Chosen { .. } => chosen += 1,
                        _ => {}
                    }
                    let action = match &issue.verdict {
                        RecordedVerdict::Chosen { action, .. } | RecordedVerdict::Forced(action) | RecordedVerdict::Refused { action, .. } => *action,
                        RecordedVerdict::Deferred(_) | RecordedVerdict::Vacant => continue,
                    };
                    match action {
                        Action::Batch(mask) => {
                            batch.entry(1 + mask.count_ones()).or_default().push(took.as_secs_f64());
                            for mind in issue.situation.running.iter().chain(issue.situation.ready.iter().enumerate().filter(|(bit, _)| (mask >> bit) & 1 == 1).map(|(_, mind)| mind)) {
                                if let Some((turn, _)) = open.get_mut(&mind.mind).and_then(|entry| entry.turn.as_mut()) {
                                    turn.decode += 1;
                                }
                            }
                        }
                        Action::Continue | Action::Switch(_) => {
                            swaps += u64::from(matches!(action, Action::Switch(_)));
                            if matches!(action, Action::Switch(_)) && !matches!(outcome.tokens, Measured::Value(t) if t > 0) {
                                empty_switches += 1;
                            }
                            let Some(mind) = super::stepped(issue) else { continue };
                            if matches!(action, Action::Switch(_)) && outcome.switching > Duration::ZERO {
                                switch_in.entry(mind.mind).or_default().push(outcome.switching);
                            }
                            let Measured::Value(tokens) = outcome.tokens else { continue };
                            match mind.phase {
                                // a switched chunk's time carries the switch, which the world adds itself (`costs.switch`): the
                                // curves are her held chunks', so no switch is counted twice
                                Phase::Prefill { .. } if tokens > 0 && matches!(action, Action::Switch(_)) => {
                                    prefill_steps += 1;
                                    prefill_moved += tokens;
                                    if let Some((turn, _)) = open.get_mut(&mind.mind).and_then(|entry| entry.turn.as_mut()) {
                                        if turn.prompt == 0 {
                                            if let Phase::Prefill { at, .. } = mind.phase {
                                                turn.at = at;
                                            }
                                        }
                                        turn.prompt += tokens;
                                    }
                                }
                                Phase::Prefill { at, .. } if tokens > 0 => {
                                    prefill_steps += 1;
                                    prefill_moved += tokens;
                                    chunk.entry(mind.mind).or_insert_with(|| ChunkFit::new(Fraction::reciprocal(lane::DECISIONS))).observe(Chunk { tokens, at, took });
                                    curve.entry(mind.mind).or_insert_with(|| ChunkCurve::new(Fraction::reciprocal(lane::DECISIONS))).observe(Chunk { tokens, at, took });
                                    node_curve.observe(Chunk { tokens, at, took });
                                    chunks_seen.push((mind.mind, tokens, at, took.as_secs_f64()));
                                    if let Some((turn, _)) = open.get_mut(&mind.mind).and_then(|entry| entry.turn.as_mut()) {
                                        if turn.prompt == 0 {
                                            turn.at = at;
                                        }
                                        turn.prompt += tokens;
                                    }
                                }
                                Phase::Decode if matches!(action, Action::Switch(_)) => {
                                    decode_steps += 1;
                                    // her depth in tokens: what her turn reused, her prompt and what she decoded so far
                                    if let Some((turn, _)) = open.get_mut(&mind.mind).and_then(|entry| entry.turn.as_mut()) {
                                        switched_decode.push(super::first_step::Switched { mind: mind.mind, depth: (turn.at + turn.prompt + turn.decode) as f64, took: took.as_secs_f64() });
                                        turn.decode += tokens;
                                    }
                                }
                                Phase::Decode => {
                                    decode_steps += 1;
                                    decode_at.push((Duration::from_secs_f64((t - origin.unwrap_or(t)).max(0.0)), mind.mind, took.as_secs_f64())); // unwrap_or: origin is set above
                                    decode.entry(mind.mind).or_default().push(took.as_secs_f64());
                                    if let Some((turn, _)) = open.get_mut(&mind.mind).and_then(|entry| entry.turn.as_mut()) {
                                        turn.decode += tokens;
                                    }
                                }
                                Phase::Prefill { .. } => {}
                            }
                        }
                        Action::Idle => {}
                    }
                }
            }
        }
    }
    // turns still open when the record ends: censored at their age then, never dropped (the longest turns are the ones
    // most likely open, so dropping them biases the tail low)
    // her last turn ended when she was last seen, unless she was still in the record's last decision: then it is open
    let mut censored = 0usize;
    for (mind, entry) in open {
        if let Some((done, began)) = entry.turn {
            turns.entry(mind).or_default().push(done);
            latencies.push((done.urgency.wait_bound().is_some(), entry.last_seen - began));
            censored += usize::from(entry.last_seen >= last_issue);
        }
    }
    let of = |bounded: bool| {
        let mut v: Vec<f64> = latencies.iter().filter(|(b, _)| *b == bounded).map(|(_, l)| *l).collect();
        v.sort_by(f64::total_cmp);
        v
    };
    let (bounded, dreams) = (of(true), of(false));
    let at = |v: &[f64], p: f64| v.get(((v.len() as f64 - 1.0) * p) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: no turn ended, NaN
    let prefill: u64 = turns.values().flatten().map(|t| t.prompt).sum();
    let decoded: u64 = turns.values().flatten().map(|t| t.decode).sum();
    println!("  recorded: {} turns ({} open at the cutoff, counted at their age): bounded {} p50 {:.1} s, p90 {:.1} s, max {:.1} s; dreams {} p50 {:.1} s, p90 {:.1} s; {} switches; {} prefill tokens, {} decoded",
        latencies.len(), censored, bounded.len(), at(&bounded, 0.5), at(&bounded, 0.9), at(&bounded, 1.0), dreams.len(), at(&dreams, 0.5), at(&dreams, 0.9), swaps, prefill, decoded);
    let empty_turns = turns.values().flatten().filter(|t| t.prompt == 0 && t.decode == 0).count();
    println!("  recorded turns that moved nothing: {empty_turns}; switches that moved nothing: {empty_switches}");
    println!("  recorded engine time {:.0} s: decode {:.0} s, prefill {:.0} s", engine_all, engine_decode, engine_prefill);
    println!("  recorded offered per decision: {}; by hour {:?}", shown(per(present_sum, issues), 2), by_hour(&hourly));
    println!("  recorded steps: prefill {} ({} tokens a step), decode {}; decisions forced {} ({} of them switches), chosen {}", prefill_steps, shown(per(prefill_moved, prefill_steps), 0), decode_steps, forced, forced_switch, chosen);
    let seconds = |s: f64| Duration::from_secs_f64(s);
    {
        let mut all: Vec<f64> = decode.values().flatten().copied().collect();
        all.sort_by(f64::total_cmp);
        let q = |p: f64| all.get(((all.len() as f64 - 1.0) * p) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: none
        let over = |cut: f64| (all.iter().filter(|&&s| s > cut).count(), all.iter().filter(|&&s| s > cut).sum::<f64>());
        println!("  recorded decode steps: p50 {:.1} ms, p90 {:.1}, p99 {:.1}, p99.9 {:.0}, max {:.0} ms; over 0.5 s {:?}, over 5 s {:?} (count, seconds)", q(0.5) * 1e3, q(0.9) * 1e3, q(0.99) * 1e3, q(0.999) * 1e3, q(1.0) * 1e3, over(0.5), over(5.0));
    }
    // A recorded step's time runs to the next decision, so the step before an idle stretch or a learning job carries
    // it. A step past OUTSIDE times her own median is that, not decode (the M5: 91 steps over 5 s, 4,563 s, against
    // a 35 ms median and a 182 ms p99.9): her step is priced at her median, the rest is a gap at its recorded time.
    let mut gaps: Vec<(Duration, Duration)> = Vec::new();
    let decode_steps: HashMap<PersonaId, Vec<Duration>> = decode
        .iter()
        .filter_map(|(mind, v)| {
            let her = median(v)?; // a mind with no recorded step has no median to price against
            Some((*mind, v.iter().map(|&s| seconds(if s > her * OUTSIDE { her } else { s })).collect()))
        })
        .collect();
    for (at, mind, s) in &decode_at {
        let Some(her) = decode.get(mind).and_then(|v| median(v)) else { continue }; // every decode step was recorded with its mind: a mind with none has no gap
        if *s > her * OUTSIDE {
            gaps.push((*at, seconds(s - her)));
        }
    }
    gaps.sort();
    println!("  gaps carried by decode steps (over {OUTSIDE}x her median): {}, {:.0} s", gaps.len(), gaps.iter().map(|(_, g)| g.as_secs_f64()).sum::<f64>());
    // the curves priced back over the very chunks they were fitted on: a replay that overprices prefill is slower than its record
    let (priced, took): (f64, f64) = chunks_seen.iter().fold((0.0, 0.0), |(p, t), (mind, tokens, at, took)| {
        let own = curve.get(mind).map(|c| c.seconds(*tokens, *at));
        let seconds = match own { Some(Measured::Value(s)) => s, _ => match node_curve.seconds(*tokens, *at) { Measured::Value(s) => s, Measured::Unmeasured => 0.0 } };
        (p + seconds, t + took)
    });
    println!("  prefill priced back: {} chunks recorded {:.0} s, the curves price them {:.0} s ({:.2}x)", chunks_seen.len(), took, priced, priced / took.max(f64::MIN_POSITIVE));
    // her held steps are replayed in turn, so they price at their mean: a switched step's extra is over that mean
    let held: HashMap<PersonaId, f64> = decode_steps.iter().filter(|(_, v)| !v.is_empty()).map(|(mind, v)| (*mind, v.iter().map(Duration::as_secs_f64).sum::<f64>() / v.len() as f64)).collect();
    let first_step = super::first_step::FirstStep::fit(&switched_decode, &held);
    match &first_step {
        Some(fit) => println!("  first step after a switch: {}", fit.describe()),
        None => println!("  first step after a switch: no switched decode step against held ones; a switch adds no decode cost here"),
    }
    let decode: HashMap<PersonaId, Duration> = decode.into_iter().filter_map(|(mind, v)| median(&v).map(|m| (mind, seconds(m)))).collect();
    let drift = drift(windows, &chunk, &decode);
    Recorded {
        turns,
        chunk,
        curve,
        node_curve,
        drift,
        decode,
        decode_steps,
        gaps,
        batch: batch.into_iter().filter_map(|(width, v)| median(&v).map(|m| (width, seconds(m)))).collect(),
        switch_in,
        first_step,
    }
}

/// What a run of the world measured.
#[derive(Debug, Default)]
struct Result {
    /// Turns of minds with a wait bound (her acts), and of background work (dreams): reported apart, so a policy that
    /// serves dreams in an act's way shows as the acts' time.
    turns: Vec<Duration>,
    background: Vec<Duration>,
    /// Prefill steps and tokens of background work (dreams), within `prefill_steps` and `prefill_tokens`.
    background_prefill: (u64, u64),
    swaps: u64,
    prefill_tokens: u64,
    prefill_steps: u64,
    busy: Duration,
    decode_busy: Duration,
    /// Prefill's engine time, and what switches added beyond the steps' own (prefill's node fit and decode's first step).
    prefill_busy: Duration,
    switch_extra: Duration,
    decode_steps: u64,
    offered: u64,
    decisions: u64,
    hourly: Vec<(u64, u64)>,
    /// Each turn's arrival in the world minus its arrival in the record.
    lag: Vec<f64>,
    transfer: Duration,
    worst_wait: Duration,
    /// Turns still open at the cutoff (counted in `turns` at their age).
    open: usize,
    /// Each bounded mind's own account, so a total cannot hide one starved resident (Codex, 2026-12-12).
    minds: HashMap<PersonaId, Resident>,
}

/// One bounded mind's account in a run: her turns finished, the longest she waited before her turn's first step, and the
/// longest she waited for any step.
#[derive(Debug, Default, Clone)]
struct Resident {
    finished: usize,
    /// Each turn's wait from ready to her first step, by the urgency she was ready with.
    initial: Vec<(Urgency, Duration)>,
    worst_wait: Duration,
}

/// The node-wide costs the whole-situation regression measured: a step's fixed part, and a switch beyond it.
#[derive(Debug, Clone, Copy)]
pub struct NodeCosts {
    pub step: Duration,
    pub switch: Duration,
}

// Replay only, single stream. Each Want mind is priced in her own units: a step of service, and for a peer the
// bind that brings her in. The peer who has waited most per unit of that service is the candidate; she takes the
// Core when she has waited longer, in those units, than the running mind has held it in its own. No quantum is set:
// both sides are measured, so a cheap switch comes soon and a dear one waits its cost out. Want prefill competes like
// decode (85% of the M5's prefill chunks follow a switch, 2026-12-14). A Want mind whose bound is spent, an urgent
// offer, a batch wider than one, or an unmeasured price keeps the ordinary lane, whose envelope steps her: the
// trial offers only its winner, so without that a peer it passes over is hidden from the envelope (303 s, 12-14).
fn unit<K>(m: &lane::Mind<K>) -> Option<Duration> {
    let step = m.step.measured()?;
    match m.phase {
        Phase::Decode => Some(step),
        Phase::Prefill { .. } => Some(step.saturating_add(m.overhead.measured()?)),
    }
}

fn amortized<K: Copy>(s: &lane::Situation<K>, envelope: bool) -> Option<K> {
    let current = s.running.as_ref()?;
    // her slack (`Mind::slack`) is spent: her wait and her switch-in reach her bound
    let spent = |m: &lane::Mind<K>| m.deadline.is_some_and(|bound| m.waited.saturating_add(m.switch_in.value()) >= bound);
    if s.batch_width != 1
        || current.urgency != Urgency::Want
        || s.ready.iter().any(|m| m.urgency == Urgency::Urgent || (envelope && m.urgency == Urgency::Want && spent(m)))
    {
        return None;
    }
    let held = current.on_core.measured()?.as_secs_f64() / unit(current)?.as_secs_f64().max(f64::MIN_POSITIVE);
    let mut winner: Option<(K, f64)> = None;
    for m in s.ready.iter().filter(|m| m.urgency == Urgency::Want) {
        let cost = m.switch_in.measured()?.saturating_add(unit(m)?).as_secs_f64();
        if cost <= 0.0 {
            return None;
        }
        let owed = m.waited.as_secs_f64() / cost;
        if winner.map_or(true, |(_, best)| owed > best) { // map_or: no candidate yet takes the first
            winner = Some((m.mind, owed));
        }
    }
    let (next, owed) = winner?;
    Some(if current.switch_unpriced || owed <= held { current.mind } else { next })
}

/// Run the world for `span` of simulated time with the lane algorithm `algorithm`.
fn run(recorded: &Recorded, costs: NodeCosts, algorithm: &'static str, span: Duration, most: NonZeroU64, whole_chunks: bool, gaps_busy: bool) -> Option<Result> {
    #[derive(Clone, Copy)]
    enum State {
        Thinking { until: Duration },
        Ready { turn: Turn, prompt_left: u64, at: u64, decode_left: u64, ready_since: Duration, began: Duration, started: bool },
        Done,
    }
    // the trial alone, and the trial that hands a mind with a spent bound back to the envelope
    let (trial, envelope) = (algorithm.starts_with("amortized"), algorithm == "amortized+envelope");
    let decider = Decider::new(lane::algorithms::<PersonaId>().ok()?.create(if trial { "linear-ucb" } else { algorithm }).ok()?, lane::DECISIONS);
    let sizing = Decider::new(chunk::algorithms().ok()?.create(chunk::RACE).ok()?, chunk::DECISIONS);
    let mut core = LaneCore::new(decider, sizing);
    // as wide as the widest batch the node recorded (its streams), or one
    core.batch_up_to(std::num::NonZeroU32::new(recorded.batch.keys().copied().max().unwrap_or(1))?); // unwrap_or: no batch recorded is a one-stream Core
    // in one order every run: the map's order is per process, and the lane breaks ties by slot, so an unordered offer made runs of one policy differ by 2x
    let minds: Vec<PersonaId> = { let mut minds: Vec<PersonaId> = recorded.turns.keys().copied().collect(); minds.sort(); minds };
    let mut next_turn: HashMap<PersonaId, usize> = minds.iter().map(|m| (*m, 0)).collect();
    let mut state: HashMap<PersonaId, State> = minds.iter().map(|m| (*m, State::Thinking { until: recorded.turns[m][0].ready_at })).collect();
    let mut active: Option<PersonaId> = None;
    // the active mind's service since her bind, as the engine records it (`PersonaEngine::holding`): her tenure
    let mut applied = 0_u64;
    let mut refused = 0_u64;
    let mut served = Duration::ZERO;
    let mut out = Result::default();
    let mut transfers: HashMap<PersonaId, usize> = HashMap::new();
    let mut decoded: HashMap<PersonaId, usize> = HashMap::new();
    // a mind never recorded switching in: the node's median transfer
    let node_transfer = median(&recorded.switch_in.values().flatten().map(Duration::as_secs_f64).collect::<Vec<_>>()).map_or(Duration::ZERO, Duration::from_secs_f64); // map_or: a node that recorded no switch prices none
    let decode_of = |mind: &PersonaId| recorded.decode.get(mind).copied().or_else(|| recorded.decode.values().copied().min()).unwrap_or(Duration::from_millis(30)); // unwrap_or: a node with no decode recorded; ESTIMATED
    // a step's time by her measured curve over chunk sizes, which holds the kernel's regimes (a line made small chunks
    // cheap here, so this world showed no thrash while the M5 sized 10-17-token chunks at 43 ms a token, 2026-12-03);
    // the curve's time a token carries the step's fixed part, so none is added
    let chunk_of = |mind: &PersonaId, tokens: u64, at: u64| -> Duration {
        let own = recorded.curve.get(mind).map(|curve| curve.seconds(tokens, at));
        let seconds = match own {
            Some(Measured::Value(seconds)) => seconds,
            Some(Measured::Unmeasured) | None => match recorded.node_curve.seconds(tokens, at) {
                Measured::Value(seconds) => seconds,
                Measured::Unmeasured => costs.step.as_secs_f64() + tokens as f64 * 0.002, // ESTIMATED: a node with no prefill recorded, 2 ms a token
            },
        };
        Duration::from_secs_f64(seconds.max(0.0))
    };
    let mut now = Duration::ZERO;
    let mut next_gap = 0usize;
    while now < span {
        // a gap that held the Core in the record (a learning job) holds it here too, once its time comes
        if gaps_busy {
            while let Some(&(at, gap)) = recorded.gaps.get(next_gap) {
                if at > now {
                    break;
                }
                now += gap;
                out.busy += gap;
                next_gap += 1;
            }
        }
        // arrivals
        for mind in &minds {
            if let Some(State::Thinking { until }) = state.get(mind).copied() {
                if until <= now {
                    let index = next_turn[mind];
                    let turn = recorded.turns[mind][index];
                    if turn.prompt == 0 && turn.decode == 0 {
                        // a turn that moved nothing in the record: she is ready again her next think later
                        next_turn.insert(*mind, index + 1);
                        state.insert(*mind, match recorded.turns[mind].get(index + 1) { Some(next) => State::Thinking { until: next.ready_at.max(now) }, None => State::Done });
                        continue;
                    }
                    out.lag.push(now.as_secs_f64() - turn.ready_at.as_secs_f64());
                    state.insert(*mind, State::Ready { turn, prompt_left: turn.prompt, at: turn.at, decode_left: turn.decode, ready_since: now, began: now, started: false });
                }
            }
        }
        core.begin();
        let mut offered: Vec<PersonaId> = Vec::new();
        let mut running_offered = None;
        let mut seen = Vec::new();
        for mind in &minds {
            let Some(State::Ready { turn, prompt_left, at, ready_since, .. }) = state.get(mind).copied() else { continue };
            let _ = turn;
            // her facts; the core's history answers every cost, as the driver's lane does
            let m = Seen {
                mind: *mind,
                urgency: turn.urgency,
                waited: now.saturating_sub(ready_since),
                deadline: turn.urgency.wait_bound(),
                phase: if prompt_left > 0 { Phase::Prefill { remaining: prompt_left, at } } else { Phase::Decode },
                held: if active == Some(*mind) { served } else { Duration::ZERO },
            };
            if trial { seen.push(m); }
            if active == Some(*mind) {
                core.offer(m, true);
                running_offered = Some(*mind);
            } else if core.offer(m, false) {
                offered.push(*mind);
            }
        }
        if offered.is_empty() && running_offered.is_none() {
            // nobody ready: the next arrival
            let wake = state.values().filter_map(|s| if let State::Thinking { until } = s { Some(*until) } else { None }).min();
            match wake {
                Some(wake) => {
                    now = wake.max(now + Duration::from_micros(1));
                    continue;
                }
                None => break,
            }
        }
        out.offered += (offered.len() + usize::from(running_offered.is_some())) as u64;
        let hour = (now.as_secs() / 3600) as usize;
        if out.hourly.len() <= hour { out.hourly.resize(hour + 1, (0, 0)); }
        out.hourly[hour].0 += (offered.len() + usize::from(running_offered.is_some())) as u64;
        out.hourly[hour].1 += 1;
        out.decisions += 1;
        if trial {
            if let Some(winner) = amortized(core.situation(), envelope) {
                applied += 1;
                core.begin();
                offered.clear();
                running_offered = None;
                for m in seen {
                    if m.mind != winner && m.urgency != Urgency::Content { continue; }
                    let running = active == Some(m.mind);
                    // a re-offer the lane refuses is counted, never the end of the run
                    if !core.offer(m, running) { refused += 1; continue; }
                    if running { running_offered = Some(m.mind); } else { offered.push(m.mind); }
                }
            }
        }
        let step = match core.decide(now, most, 0) {
            Closed::Decided(step) => step,
            Closed::Undecided => return None,
        };
        let stepped: Vec<PersonaId> = match step.action {
            Action::Continue => running_offered.into_iter().collect(),
            Action::Switch(slot) => offered.get(usize::from(slot)).copied().into_iter().collect(),
            Action::Batch(mask) => running_offered.into_iter().chain(offered.iter().enumerate().filter(|(bit, _)| (mask >> bit) & 1 == 1).map(|(_, m)| *m)).collect(),
            Action::Idle => Vec::new(),
        };
        if stepped.is_empty() {
            now += Duration::from_millis(1);
            continue;
        }
        let width = stepped.len() as u32;
        let drift = recorded.drift_at(now); // the node as it ran at this time in the record
        let mut took_total = Duration::ZERO;
        for (index, mind) in stepped.iter().enumerate() {
            let Some(State::Ready { turn, mut prompt_left, mut at, mut decode_left, began, started, .. }) = state.get(mind).copied() else { continue };
            let switched = active != Some(*mind) && index == 0;
            let mut transfer = Duration::ZERO;
            if switched {
                out.swaps += 1;
                transfer = match recorded.switch_in.get(mind).filter(|v| !v.is_empty()) {
                    Some(recorded) => {
                        let next = transfers.entry(*mind).or_default();
                        let took = recorded[*next % recorded.len()];
                        *next += 1;
                        took
                    }
                    None => node_transfer,
                };
                out.transfer += transfer;
                core.observe(Observation::SwitchedIn { mind: *mind, took: transfer });
                active = Some(*mind);
                served = Duration::ZERO;
            }
            if !started {
                out.minds.entry(*mind).or_default().initial.push((turn.urgency, now.saturating_sub(began)));
            }
            if !started {
                core.observe(Observation::Reused { mind: *mind, reused: turn.at, prompt: turn.at + turn.prompt });
            }
            let (tokens, prefill, took) = if prompt_left > 0 && width == 1 {
                let tokens = if whole_chunks { most.get() } else { step.tokens }.min(prompt_left).max(1);
                let extra = if switched { costs.switch } else { Duration::ZERO };
                out.switch_extra += extra;
                let took = chunk_of(mind, tokens, at).mul_f64(drift) + extra;
                out.prefill_busy += took;
                prompt_left -= tokens;
                let from = at;
                at += tokens;
                out.prefill_tokens += tokens;
                out.prefill_steps += 1;
                if turn.urgency.wait_bound().is_none() {
                    out.background_prefill.0 += 1;
                    out.background_prefill.1 += tokens;
                }
                (tokens, (true, from), took)
            } else {
                let single = match recorded.decode_steps.get(mind).filter(|v| !v.is_empty()) {
                    // her own steps as recorded carry the node's state at their time: no drift on top
                    Some(steps) => {
                        let next = decoded.entry(*mind).or_default();
                        let took = steps[*next % steps.len()];
                        *next += 1;
                        took
                    }
                    None => decode_of(mind).mul_f64(drift),
                };
                let took = (if width > 1 { recorded.batch.get(&width).copied().unwrap_or(single * width) } else { single }) // unwrap_or: a width never recorded is priced as that many single steps; ESTIMATED
                    + {
                        let extra = match (&recorded.first_step, switched) {
                            (Some(fit), true) => fit.at(at),
                            (None, _) | (_, false) => Duration::ZERO,
                        };
                        out.switch_extra += extra;
                        extra
                    };
                decode_left = decode_left.saturating_sub(1);
                out.decode_busy += took / width;
                out.decode_steps += 1;
                (1, (false, at), took)
            };
            if active == Some(*mind) {
                served += took; // her step's time; the bind before it is not her service
            }
            let took = took + transfer;
            took_total = took_total.max(took);
            core.observe(Observation::Stepped { mind: *mind, took, tokens, at: prefill.1, prefill: prefill.0, switched });
            if prompt_left == 0 && decode_left == 0 {
                core.observe(Observation::TurnEnded { mind: *mind, decoded: turn.decode });
                if turn.urgency.wait_bound().is_some() {
                    out.minds.entry(*mind).or_default().finished += 1;
                }
                if turn.urgency.wait_bound().is_some() { &mut out.turns } else { &mut out.background }.push(now + took_total - began);
                let index = next_turn[mind] + 1;
                next_turn.insert(*mind, index);
                let next = recorded.turns[mind].get(index).copied();
                // her next turn arrives when it did in the record, or when this one ends if that is later (she cannot start it
                // sooner): observed arrivals preserved (chaining think times onto the world's own ends drifted 30 min)
                state.insert(*mind, match next { Some(next) => State::Thinking { until: next.ready_at.max(now + took_total) }, None => State::Done });
                if active == Some(*mind) {
                    active = None;
                }
            } else {
                state.insert(*mind, State::Ready { turn, prompt_left, at, decode_left, ready_since: now + took_total, began, started: true });
            }
        }
        // the longest wait of a bounded mind not stepped
        for (mind, s) in &state {
            if let State::Ready { turn, ready_since, .. } = s {
                if turn.urgency.wait_bound().is_some() && !stepped.contains(mind) {
                    let waited = (now + took_total).saturating_sub(*ready_since);
                    out.worst_wait = out.worst_wait.max(waited);
                    let worst = &mut out.minds.entry(*mind).or_default().worst_wait;
                    *worst = (*worst).max(waited);
                }
            }
        }
        now += took_total;
        out.busy += took_total;
    }
    // the same cutoff as the record: turns still open count at their age then
    for s in state.values() {
        if let State::Ready { turn, began, .. } = s {
            if turn.urgency.wait_bound().is_some() { &mut out.turns } else { &mut out.background }.push(now.saturating_sub(*began));
            out.open += 1;
        }
    }
    if trial { println!("  {algorithm} applied {applied} / {} decisions, {refused} re-offers refused", out.decisions); }
    Some(out)
}

pub fn replay(windows: &[&Window], costs: NodeCosts, span: Duration) {
    let mut recorded = record(windows);
    // `--acts-only`: the same world without its background work, the floor a dream policy is judged against
    if std::env::args().any(|arg| arg == "--acts-only") {
        recorded.turns.values_mut().for_each(|turns| turns.retain(|turn| turn.urgency.wait_bound().is_some()));
        recorded.turns.retain(|_, turns| !turns.is_empty());
    }
    let turns: usize = recorded.turns.values().map(Vec::len).sum();
    println!("world: {} minds, {} recorded turns, {} fitted chunk costs, {} decode costs, batch widths {:?}", recorded.turns.len(), turns, recorded.chunk.len(), recorded.decode.len(), { let mut w: Vec<_> = recorded.batch.iter().map(|(w, d)| (*w, d.as_millis())).collect(); w.sort(); w });
    let drifts: Vec<f64> = recorded.drift.iter().map(|&(_, r)| r).collect();
    println!("  drift over {} windows (actual / whole-record fit): min {:.2}, median {}, max {:.2}", drifts.len(), drifts.iter().copied().fold(f64::INFINITY, f64::min), shown(median(&drifts), 2), drifts.iter().copied().fold(0.0, f64::max));
    let transfers: Vec<f64> = recorded.switch_in.values().flatten().map(Duration::as_secs_f64).collect();
    println!("  switch transfers recorded: {} over {} minds, median {} ms", transfers.len(), recorded.switch_in.len(), shown(median(&transfers).map(|secs| secs * 1e3), 3));
    println!("  node costs: a step's fixed part {} ms, a switch beyond the step it forces {} ms; span {} s", costs.step.as_millis(), costs.switch.as_millis(), span.as_secs());
    let Some(most) = NonZeroU64::new(2048) else { return };
    for (algorithm, whole, gaps_busy) in [("amortized", false, false), ("amortized+envelope", false, false), ("linear-ucb", false, false), ("need-first", false, false), ("cost-model", false, false), ("least-left", false, false), ("least-left", true, false), ("linear-ucb", true, false), ("need-first", true, false), ("linear-ucb", false, true)] {
        let Some(mut result) = run(&recorded, costs, algorithm, span, most, whole, gaps_busy) else {
            println!("  {algorithm}: could not run");
            continue;
        };
        let mut lag = result.lag.clone();
        lag.sort_by(f64::total_cmp);
        let lq = |p: f64| lag.get(((lag.len() as f64 - 1.0) * p) as usize).copied().unwrap_or(f64::NAN); // unwrap_or: no arrival
        println!("  {algorithm} arrival lag vs record: p10 {:.0} s, p50 {:.0} s, p90 {:.0} s, max {:.0} s", lq(0.1), lq(0.5), lq(0.9), lq(1.0));
        println!("  {algorithm}{} by hour {:?}", if whole { " whole" } else { "" }, by_hour(&result.hourly));
        result.turns.sort();
        result.background.sort();
        let q = |p: f64| result.turns.get(((result.turns.len() as f64 - 1.0) * p) as usize).map_or(f64::NAN, Duration::as_secs_f64); // map_or: no turn finished
        let bq = |p: f64| result.background.get(((result.background.len() as f64 - 1.0) * p) as usize).map_or(f64::NAN, Duration::as_secs_f64); // map_or: no dream finished
        println!("  {algorithm:>11} dreams: {} turns, p50 {:.1} s, p90 {:.1} s, max {:.1} s; prefill {} steps, {} tokens a step", result.background.len(), bq(0.5), bq(0.9), bq(1.0), result.background_prefill.0, shown(per(result.background_prefill.1, result.background_prefill.0), 0));
        println!(
            "  {algorithm:>11}{}{}: {} offered a decision, {} prefill steps, {} decode steps; {} turns ({} open at the cutoff), p50 {:.1} s, p90 {:.1} s; {} swaps; prefill {} tokens a step, {:.0} tok/s of busy; worst bounded wait {:.1} s; busy {:.0} s, decoding {:.0} s ({:.0}%), switch transfers {:.1} s",
            if whole { " whole chunks" } else { "" }, if gaps_busy { " gaps-busy" } else { " gaps-idle" }, shown(per(result.offered, result.decisions), 2), result.prefill_steps, result.decode_steps, result.turns.len(), result.open, q(0.5), q(0.9), result.swaps,
            shown(per(result.prefill_tokens, result.prefill_steps), 0),
            result.prefill_tokens as f64 / result.busy.as_secs_f64().max(f64::MIN_POSITIVE),
            result.worst_wait.as_secs_f64(), result.busy.as_secs_f64(), result.decode_busy.as_secs_f64(), 100.0 * result.decode_busy.as_secs_f64() / result.busy.as_secs_f64().max(f64::MIN_POSITIVE), result.transfer.as_secs_f64()
        );
        println!("  {algorithm:>11} engine time: prefill {:.0} s ({} tokens), decode {:.0} s, switches beyond their steps {:.0} s, transfers {:.0} s",
            result.prefill_busy.as_secs_f64(), result.prefill_tokens, result.decode_busy.as_secs_f64(), result.switch_extra.as_secs_f64(), result.transfer.as_secs_f64());
        let mut minds: Vec<_> = result.minds.iter().collect();
        minds.sort_by_key(|(mind, _)| **mind);
        for (mind, resident) in minds {
            let initial = [Urgency::Urgent, Urgency::Want, Urgency::Content].into_iter().filter_map(|urgency| {
                let mut waits: Vec<f64> = resident.initial.iter().filter(|(u, _)| *u == urgency).map(|(_, w)| w.as_secs_f64()).collect();
                waits.sort_by(f64::total_cmp);
                let at = |p: f64| waits[((waits.len() - 1) as f64 * p) as usize];
                (!waits.is_empty()).then(|| format!("{urgency:?} n={} p50 {:.1} p90 {:.1} max {:.1} s", waits.len(), at(0.5), at(0.9), at(1.0)))
            }).collect::<Vec<_>>().join("; ");
            println!("    {mind:?}: {} bounded turns finished, worst bounded wait {:.1} s; initial wait {initial}", resident.finished, resident.worst_wait.as_secs_f64());
        }
    }
}
