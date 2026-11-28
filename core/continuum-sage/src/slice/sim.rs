//! The lane in simulation: any control law against any workload, in milliseconds, on any machine.
//!
//! A workload is the minds sharing the lane: each with her need (and when it changes), her step
//! time, how many steps a turn of hers decodes, and how long she spends off the lane between turns
//! (tools, perception, thought: her own workers, never waiting on the lane). Write one by hand, or
//! fit one from a live trace ([`Workload::fit`]). [`run`] drives the lane's one decider ([`Steer`], the decision code
//! serving runs) through it, records its causal inputs as a [`Trace`],
//! and reports what a live read reports: throughput, each mind's worst wait and share.

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::num::NonZeroU64;
use std::time::Duration;

use crate::component::Need;

use crate::frame::device::{Device, Prefill};
use crate::dataflow::Emitter;
use crate::frame::{DecodeRows, Entry, Grant, Kind, PrefillChunk, Receipt, Units};
use super::room::{Cold, Room};
use crate::decide::cases::prefetch::Prefetch;
use crate::decide::cases::lane::{Mind, Phase, SLOTS};
use crate::decide::cases::lane_steer::Steer;
use crate::decide::{Decider, Measured};
use super::trace::{Event, Timed, Trace};
use super::trace::Next;

/// One mind's load on the lane.
#[derive(Debug, Clone)]
pub struct MindLoad<K> {
    pub mind: K,
    pub need: Need,
    /// Her need changing at these offsets from the start.
    pub changes: Vec<(Duration, Need)>,
    /// One decode step of hers.
    pub step: Duration,
    /// Steps per turn.
    pub turn: u64,
    /// Off the lane between turns.
    pub rest: Duration,
    /// When her first turn arrives.
    pub starts: Duration,
    /// Fresh tokens each of her turns prefills before it decodes (0: her turns decode only).
    pub prompt: u64,
    /// Her KV, in bytes, as the stream holds it when she is bound: what a dedicated device copies back.
    pub kv: u64,
}

/// The minds sharing one lane, and what a switch costs.
#[derive(Debug, Clone)]
pub struct Workload<K> {
    pub minds: Vec<MindLoad<K>>,
    pub switch: Duration,
    /// Fresh tokens a prefill step takes: the lane steps a prompt chunk by chunk.
    pub chunk: std::num::NonZeroU64,
    /// The streams the engine binds: the most minds one decode dispatch composes. One is a frame of one, the step
    /// it replaced.
    pub width: std::num::NonZeroU32,
}

/// What a run measured.
#[derive(Debug, Clone)]
pub struct Report<K> {
    pub control: &'static str,
    pub steps: u64,
    /// Of the steps, the decode steps and the prompt tokens prefilled.
    pub decoded: u64,
    pub prefilled: u64,
    /// Where the lane's time went: prefilling prompts, decoding, and switching minds (each bind included).
    pub prefilling: Duration,
    pub decoding: Duration,
    pub switching: Duration,
    /// The device the run was priced on.
    pub device: &'static str,
    pub switches: u64,
    /// Frames whose lead had nothing that fit (under the whole grant, none should), and leaves that broke the Units
    /// contract: both end the run, each counted, until the lane grants frames by budget and defers an entry instead.
    pub deferred: u64,
    pub broken: Vec<crate::frame::Broken>,
    /// Decisions the decider answered with no action (it never defers and closes each decision at the next).
    pub undecided: u64,
    /// Steps per second of lane time (stepping and switching; idle excluded).
    pub throughput: f64,
    /// Each mind's longest wait: from her turn arriving, or her last step, to her next step.
    pub worst_wait: HashMap<K, Duration>,
    /// Each mind's share of the lane's stepping.
    pub share: HashMap<K, f64>,
}

impl<K> Report<K> {
    /// The longest any mind waited; `None` when nobody waited.
    pub fn worst(&self) -> Option<Duration> {
        self.worst_wait.values().copied().max()
    }
}

struct State {
    /// Steps left in her turn; 0 while she is off the lane.
    left: u64,
    /// Fresh tokens of her turn still to prefill, before its decode steps.
    fresh: u64,
    resume: Duration,
    next_change: usize,
    /// When she was last served or her turn arrived, while she has steps left.
    waiting_since: Option<Duration>,
}

/// What a run is priced on: the device's costs, its room for minds' KV, and the prefetch decision that says when a
/// parked mind's move starts.
pub struct On<'a, K> {
    pub device: &'a dyn Device,
    pub room: &'a mut Room<K>,
    pub prefetch: &'a mut Decider<Prefetch>,
    /// Where the frames' receipts go, in order (`frame::FRAMES`); `None`: the run publishes none.
    pub receipts: Option<&'a mut Emitter<Receipt<K>>>,
}

/// When the provider looks, and the lane's own bind: what every mind's switch costs before her bytes.
#[derive(Clone, Copy)]
struct Now {
    now: Duration,
    switch: Duration,
}

/// One mind as the lane sees her now: the provider's half of the decision, from what the simulator owns, in the
/// lane's own types, so every lane algorithm reads the same fields serving fills.
fn seen<K: Copy>(load: &MindLoad<K>, state: &State, need: Need, cold: Cold, at: Now) -> Mind<K> {
    let Now { now, switch } = at;
    Mind {
        mind: load.mind,
        urgency: need.urgency,
        waited: state.waiting_since.map_or(Duration::ZERO, |since| now.saturating_sub(since)), // map_or: a mind not waiting has waited nothing
        deadline: need.urgency.wait_bound(),
        phase: if state.fresh > 0 { Phase::Prefill { remaining: state.fresh } } else { Phase::Decode },
        kv_bytes: Measured::Value(load.kv),
        cold_bytes: Measured::Value(cold.bytes),
        remaining: Measured::Value(state.left),
        step: Measured::Value(load.step),
        switch_in: Measured::Value(switch + cold.wait),
        overhead: Measured::Unmeasured,
        prefix_hit: Measured::Unmeasured,
        waiting: Measured::Value(need.waiting as u64),
    }
}

/// Drive the lane's one decider (`steer`, the decision code serving runs) through `load` for `length` of simulated
/// time: each turn prefills its prompt chunk by chunk at the device's rate, then decodes; a switch costs the lane's
/// own plus waiting for her KV, if the room had parked her; a batch decision composes its minds' decode rows into one
/// frame. The causal inputs (needs, arrivals, steps, switches, fetches, completions) are recorded as a [`Trace`].
pub fn run<K: Copy + Eq + Hash + Ord + Debug + Send + Sync + 'static>(steer: &mut Steer<K>, load: &Workload<K>, on: On<'_, K>, length: Duration) -> (Report<K>, Trace<K>) {
    let On { device, room, prefetch, mut receipts } = on;
    let mut frame = 0u64;
    let mut trace = Trace { control: steer.algorithm(), events: Vec::new() };
    let mut states: Vec<State> =
        load.minds.iter().map(|m| State { left: 0, fresh: 0, resume: m.starts, next_change: 0, waiting_since: None }).collect();
    let mut needs: Vec<Need> = load.minds.iter().map(|m| m.need).collect();
    let mut report = Report {
        control: steer.algorithm(),
        steps: 0,
        decoded: 0,
        prefilled: 0,
        prefilling: Duration::ZERO,
        decoding: Duration::ZERO,
        switching: Duration::ZERO,
        device: device.name(),
        switches: 0,
        deferred: 0,
        broken: Vec::new(),
        undecided: 0,
        throughput: 0.0,
        worst_wait: HashMap::new(),
        share: HashMap::new(),
    };
    for m in &load.minds {
        trace.events.push(Timed { at: Duration::ZERO, event: Event::Need(m.mind, m.need) });
    }
    let (mut now, mut busy) = (Duration::ZERO, Duration::ZERO);
    let mut stepped: HashMap<K, Duration> = HashMap::new();
    let mut running: Option<usize> = None;
    let mut ranked: Vec<usize> = Vec::with_capacity(load.minds.len());
    let mut forecast = Vec::with_capacity(SLOTS);
    let copy = |bytes: u64| device.copy(bytes);
    while now < length {
        for (i, (m, s)) in load.minds.iter().zip(states.iter_mut()).enumerate() {
            while let Some((changed, need)) = m.changes.get(s.next_change).copied().filter(|(at, _)| *at <= now) {
                needs[i] = need;
                trace.events.push(Timed { at: changed, event: Event::Need(m.mind, need) });
                s.next_change += 1;
            }
            if s.left == 0 && s.resume <= now {
                s.left = m.turn;
                s.fresh = m.prompt;
                s.waiting_since = Some(s.resume); // her turn arrived then, however late the lane noticed
                trace.events.push(Timed { at: s.resume, event: Event::Ready(m.mind) });
            }
        }
        // a mind whose turn ended runs no longer: the room may park her
        running = running.filter(|&i| states[i].left > 0);
        room.tick(now, running.map(|i| load.minds[i].mind), copy, prefetch);
        // the provider: the running mind while her turn lasts, then every other mind in a turn, the longest waiting first
        ranked.clear();
        ranked.extend((0..load.minds.len()).filter(|&j| Some(j) != running && states[j].left > 0 && states[j].resume <= now));
        ranked.sort_by_key(|&j| states[j].waiting_since);
        ranked.truncate(SLOTS);
        {
            let situation = steer.situation();
            let at = Now { now, switch: load.switch };
            situation.running = running.map(|i| seen(&load.minds[i], &states[i], needs[i], room.cold(load.minds[i].mind, now, copy), at));
            situation.ready.clear();
            situation.ready.extend(ranked.iter().map(|&j| seen(&load.minds[j], &states[j], needs[j], room.cold(load.minds[j].mind, now, copy), at)));
            situation.batch_width = load.width.get();
            situation.background_owed = false;
        }
        let action = steer.decide(now);
        // the lane publishes when it expects to step each ready mind; the room moves pages against that, never its own guess
        if let Some(action) = action {
            steer.forecast(action, &mut forecast);
            room.hear(now, &forecast);
        }
        let members: Vec<K> = match action {
            Some(action) => steer.members(action).map(|mind| mind.mind).collect(),
            None => {
                report.undecided += 1;
                Vec::new()
            }
        };
        let Some(&lead) = members.first() else {
            // Nobody has decoding to do: the lane idles until the next turn arrives, or a planned move falls due.
            trace.events.push(Timed { at: now, event: Event::Decide(Next::Idle) });
            let resume = states.iter().filter(|s| s.left == 0).map(|s| s.resume).filter(|r| *r > now).min();
            match resume.into_iter().chain(room.next_due(now)).min() {
                Some(resume) => {
                    now = resume;
                    continue;
                }
                None => break,
            }
        };
        let Some(i) = load.minds.iter().position(|m| m.mind == lead) else { break };
        if running != Some(i) {
            trace.events.push(Timed { at: now, event: Event::Decide(Next::Switch(lead)) });
            if let Some(previous) = running {
                report.switches += 1;
                room.left(load.minds[previous].mind, now);
            }
            // her KV is a pointer away if the room kept her or a prefetch landed her; else the lane waits on her move
            let brought = room.bring_in(lead, now, copy, prefetch);
            let took = load.switch + brought.waited;
            now += took;
            busy += took;
            steer.switched(took);
            trace.events.push(Timed { at: now, event: Event::Switched(lead, took) });
            report.switching += took;
            if let Some(fetched) = brought.fetched {
                trace.events.push(Timed { at: now, event: Event::Fetched(lead, fetched) });
            }
            // the Streamer works beside the lane: the moment she is in, the one she replaced may make room for the next
            room.tick(now, Some(lead), copy, prefetch);
            running = Some(i);
        } else {
            trace.events.push(Timed { at: now, event: Event::Decide(Next::Continue) });
        }
        if let Some(since) = states[i].waiting_since {
            let worst = report.worst_wait.entry(lead).or_default();
            *worst = (*worst).max(now.saturating_sub(since));
        }
        // The frame (cutover step 3): the lead's entry first, a chunk of her prompt or her decode row; a batch decision's
        // other minds' decode rows composed beside hers (minds still prefilling wait for their own frame). Each entry's
        // unit is the parent's choice within the frame's grant (the whole one, until the lane grants by budget).
        frame += 1;
        let (took, entries) = if states[i].fresh > 0 {
            let mut chunk = PrefillChunk { fresh: states[i].fresh, most: load.chunk.get(), device };
            let did = match chunk.run(&[], Grant::WHOLE) {
                Ok(Some((_, did))) => did,
                Ok(None) => {
                    report.deferred += 1;
                    break;
                }
                Err(broken) => {
                    report.broken.push(broken);
                    break;
                }
            };
            let tokens = did.did.0;
            states[i].fresh = chunk.fresh;
            report.prefilled += tokens;
            steer.moved(tokens);
            let took = device.prefill(Prefill { tokens });
            report.prefilling += took;
            (took, vec![Entry { mind: lead, kind: Kind::Prefill, unit: tokens }])
        } else {
            let order: Vec<usize> = members.iter().filter_map(|key| load.minds.iter().position(|m| m.mind == *key)).filter(|&j| states[j].fresh == 0).collect();
            let mut rows = DecodeRows { steps: order.iter().map(|&j| load.minds[j].step).collect(), width: u64::from(load.width.get()), device };
            let did = match rows.run(&[], Grant::WHOLE) {
                Ok(Some((_, did))) => did,
                Ok(None) => {
                    report.deferred += 1;
                    break;
                }
                Err(broken) => {
                    report.broken.push(broken);
                    break;
                }
            };
            let taken = &order[..usize::try_from(did.did.0).map_or(order.len(), |n| n.min(order.len()))]; // map_or: rows past usize are every row
            let took = device.decode(&rows.steps[..taken.len()]);
            report.decoded += taken.len() as u64;
            report.decoding += took;
            steer.moved(taken.len() as u64);
            (took, taken.iter().map(|&j| Entry { mind: load.minds[j].mind, kind: Kind::Decode, unit: 1 }).collect())
        };
        publish(&mut receipts, Receipt::Built { frame, entries: entries.clone() });
        now += took;
        busy += took;
        report.steps += 1;
        publish(&mut receipts, Receipt::Landed { frame, took });
        for entry in &entries {
            let Some(j) = load.minds.iter().position(|m| m.mind == entry.mind) else { continue };
            let s = &mut states[j];
            if entry.kind == Kind::Decode {
                if j != i {
                    if let Some(since) = s.waiting_since {
                        let worst = report.worst_wait.entry(entry.mind).or_default();
                        *worst = (*worst).max(now.saturating_sub(took).saturating_sub(since));
                    }
                }
                s.left = s.left.saturating_sub(1);
            }
            *stepped.entry(entry.mind).or_default() += took;
            publish(&mut receipts, Receipt::Gave { frame, mind: entry.mind, kind: entry.kind, did: entry.unit });
            trace.events.push(Timed { at: now, event: Event::Stepped(entry.mind, took) });
            if s.left == 0 {
                s.waiting_since = None;
                s.resume = now + load.minds[j].rest;
                room.left(entry.mind, now);
                trace.events.push(Timed { at: now, event: Event::Done(entry.mind) });
            } else {
                s.waiting_since = Some(now);
            }
        }
    }
    report.throughput = if busy.is_zero() { 0.0 } else { report.steps as f64 / busy.as_secs_f64() };
    let total: Duration = stepped.values().sum();
    report.share = stepped.into_iter().map(|(k, d)| (k, d.as_secs_f64() / total.as_secs_f64().max(f64::MIN_POSITIVE))).collect();
    (report, trace)
}

impl<K: Copy + Eq + Hash + Ord> Workload<K> {
    /// A room of `capacity` bytes holding this load's minds (`NonZeroU64::MAX`: every one), reading times against `bound`.
    pub fn room(&self, capacity: NonZeroU64, bound: Duration) -> Room<K> {
        Room::new(capacity, self.minds.iter().map(|m| (m.mind, m.kv)), bound)
    }

    /// The load a trace carried, as means per mind: her step, her turn length, her time off the
    /// lane, her first need and its changes; the lane's switch. Drives the simulator on what a
    /// live node actually saw.
    pub fn fit(trace: &Trace<K>) -> Self {
        #[derive(Default)]
        struct Seen {
            need: Option<Need>,
            changes: Vec<(Duration, Need)>,
            step: (Duration, u32),
            turns: (u64, u32),
            in_turn: u64,
            rest: (Duration, u32),
            done_at: Option<Duration>,
            first_ready: Option<Duration>,
        }
        /// Her record, in first-seen order.
        fn of<'a, K: Copy + Eq + Hash>(seen: &'a mut HashMap<K, Seen>, order: &mut Vec<K>, k: &K) -> &'a mut Seen {
            if !seen.contains_key(k) {
                order.push(*k);
            }
            seen.entry(*k).or_default()
        }
        let mut order: Vec<K> = Vec::new();
        let mut seen: HashMap<K, Seen> = HashMap::new();
        let mut switch = (Duration::ZERO, 0u32);
        for Timed { at, event } in &trace.events {
            let now = *at;
            match event {
                Event::Decide(_) => {}
                Event::Switched(_, took) => switch = (switch.0 + *took, switch.1 + 1),
                Event::Fetched(..) => {} // a fetch is the device's cost, not the load's: a replay prices it on its own device
                Event::Need(k, need) => {
                    let s = of(&mut seen, &mut order, k);
                    match s.need {
                        None => s.need = Some(*need),
                        Some(_) => s.changes.push((now, *need)),
                    }
                }
                Event::Ready(k) => {
                    let s = of(&mut seen, &mut order, k);
                    s.first_ready.get_or_insert(now);
                    if let Some(done) = s.done_at.take() {
                        s.rest = (s.rest.0 + now.saturating_sub(done), s.rest.1 + 1);
                    }
                }
                Event::Stepped(k, took) => {
                    let s = of(&mut seen, &mut order, k);
                    s.step = (s.step.0 + *took, s.step.1 + 1);
                    s.in_turn += 1;
                }
                Event::Done(k) => {
                    let s = of(&mut seen, &mut order, k);
                    s.turns = (s.turns.0 + s.in_turn, s.turns.1 + 1);
                    s.in_turn = 0;
                    s.done_at = Some(now);
                }
            }
        }
        let mean = |(sum, n): (Duration, u32)| if n == 0 { Duration::ZERO } else { sum / n };
        let minds = order
            .into_iter()
            .filter_map(|k| {
                let s = seen.remove(&k)?;
                // A mind never ready in the trace never competed; replaying her, she never does.
                let starts = s.first_ready?;
                let need = s.need.unwrap_or_default(); // JUSTIFIED: a mind that never said her need runs at the need the slicer gives an unannounced one
                let turn = if s.turns.1 == 0 { s.in_turn.max(1) } else { s.turns.0 / u64::from(s.turns.1) };
                Some(MindLoad {
                    mind: k,
                    need,
                    changes: s.changes,
                    step: mean(s.step),
                    turn: turn.max(1),
                    rest: mean(s.rest),
                    starts,
                    prompt: 0, // the trace carries no prefill or KV size: a fitted load decodes only
                    kv: 0,
                })
            })
            .collect();
        Workload { minds, switch: mean(switch), chunk: std::num::NonZeroU64::MIN, width: std::num::NonZeroU32::MIN } // no prompt to chunk; one stream, as the trace ran
    }
}

#[cfg(test)]
mod tests {
    mod frames; // the frame in the simulator (slice/sim/tests/frames.rs)
    mod fairness; // the lane's shares and wait bounds, by stride (slice/sim/tests/fairness.rs)
    use super::*;
    use crate::frame::device::{Dedicated, Unified};
    /// The lane's own tests decode only (their minds' prompts are 0), on the M5's measured prefill.
    const M5: Unified = Unified::M5_AT_64K;
    const CHUNK: std::num::NonZeroU64 = std::num::NonZeroU64::MIN;
    use crate::component::Urgency;
    use crate::decide::cases::lane_stride as stride;


    /// Three residents as the M5 runs them: 20 ms steps, turns of a few hundred tokens, seconds of
    /// tool work off the lane between turns.
    fn residents() -> Workload<char> {
        let mind = |mind, urgency, turn, rest_ms| MindLoad {
            mind,
            need: Need { urgency, waiting: 0 },
            changes: Vec::new(),
            step: Duration::from_millis(20),
            turn,
            rest: Duration::from_millis(rest_ms),
            starts: Duration::ZERO,
            prompt: 0,
            kv: 0,
        };
        Workload {
            minds: vec![mind('a', Urgency::Want, 400, 3_000), mind('b', Urgency::Want, 250, 1_500), mind('c', Urgency::Urgent, 600, 5_000)],
            switch: Duration::from_millis(26),
            chunk: CHUNK,
            width: std::num::NonZeroU32::MIN,
        }
    }

    // what this catches: a lane algorithm that cannot be compared before it reaches a live node, or one that the
    // simulator runs apart from serving. Every algorithm registered for the lane runs on the same load through the
    // one decider serving uses, by name, and each keeps every mind inside her bound (the envelope's guarantee).
    #[test]
    fn every_lane_algorithm_runs_on_one_workload_through_the_serving_decider() {
        let load = residents();
        let names: Vec<&'static str> = crate::decide::cases::lane::algorithms::<char>().expect("test: the lane's registry").names().collect(); // expect: the registry builds
        assert!(names.contains(&stride::NAME) && names.len() >= 4, "{names:?}");
        for name in names {
            let mut lane = Steer::new(name).expect("test: a registered name"); // expect: the names come from the registry
            let (report, _) = simulate(&mut lane, &load, Day { device: &M5, capacity: NonZeroU64::MAX, algorithm: "baseline", length: Duration::from_secs(300) });
            assert_eq!(report.control, name);
            assert!(report.steps > 1_000 && report.undecided == 0, "{name}: {} steps, {} undecided", report.steps, report.undecided);
            assert!(report.worst().is_none_or(|w| w <= Duration::from_secs(1)), "{name} waited {:?}", report.worst());
        }
    }

    // what this catches: a decision that is not a pure function of what the provider published (a hidden clock, a
    // hash order). The decider's own records replay through a fresh policy of the same algorithm, choice for choice.
    #[test]
    fn the_lanes_decisions_replay_exactly_from_its_records() {
        let mut lane = steer();
        let _ = simulate(&mut lane, &residents(), Day { device: &M5, capacity: NonZeroU64::MAX, algorithm: "baseline", length: Duration::from_secs(120) });
        let mut fresh = crate::decide::cases::lane::algorithms::<char>().and_then(|a| a.create(stride::NAME)).expect("test: stride is registered"); // expect: the test's own name
        let replayed = crate::decide::replay(lane.decider().records(), fresh.as_mut());
        let chosen = replayed.iter().filter(|r| r.recorded.is_some()).count();
        assert!(chosen > 1_000, "replayed {chosen} decisions");
        assert!(replayed.iter().all(|r| r.recorded == r.chosen), "a replay chose differently from the record");
    }

    // what this catches: a live trace that cannot drive the simulator. The workload fitted from a
    // run's trace gives back each mind's step, turn length and need, and the lane's switch.
    #[test]
    fn a_trace_fits_back_into_its_workload() {
        let load = residents();
        let (_, trace) = simulate(&mut steer(), &load, Day { device: &M5, capacity: NonZeroU64::MAX, algorithm: "baseline", length: Duration::from_secs(300) });
        let fitted = Workload::fit(&trace);
        assert_eq!(fitted.switch, load.switch);
        for (want, got) in load.minds.iter().zip(&fitted.minds) {
            assert_eq!((got.mind, got.step, got.turn, got.need), (want.mind, want.step, want.turn, want.need));
            let rest = got.rest.as_secs_f64() / want.rest.as_secs_f64();
            assert!((rest - 1.0).abs() < 0.05, "{}: rest {:?} vs {:?}", want.mind, got.rest, want.rest);
        }
    }

    // what this catches (Joel, 2026-11-26: "Can we record or simulate anything? How do we optimize?"; "If it's by a
    // learning algorithm with feedback it'll figure it out"): a question about the 5090 that only a live window
    // could answer. Kimi's real cold prompt (175,195 tokens) beside Sahar's (68,583), their KV at the stream's
    // 8,704 MiB, the 5090's measured prefill; the link is a fixture (25 GB/s pinned), not a measurement. The run
    // says what costs the lane: a copy only when the card's room cannot hold every mind.
    #[test]
    fn the_5090s_day_switches_by_pointer_when_her_room_holds_both_and_copies_when_it_does_not() {
        let load = day(&[('k', 175_195), ('s', 68_583)]);
        let five_090 = Dedicated::rtx_5090(25.0e9);
        let unified = Unified { prefill: five_090.prefill, batch: five_090.batch };
        let (shared, _) = simulate(&mut steer(), &load, Day { device: &unified, capacity: NonZeroU64::MAX, algorithm: "baseline", length: DAY });
        let (both, _) = simulate(&mut steer(), &load, Day { device: &five_090, capacity: room(2 * KV), algorithm: "baseline", length: DAY });
        let (one, _) = simulate(&mut steer(), &load, Day { device: &five_090, capacity: room(KV), algorithm: "baseline", length: DAY });
        for (label, report) in [("unified", &shared), ("room for both", &both), ("room for one", &one)] {
            println!("{label}: prefilling {:.0} s, switching {:.2} s over {} switches", report.prefilling.as_secs_f64(), report.switching.as_secs_f64(), report.switches);
        }
        assert!(one.switches > 0 && both.switches > 0, "the minds alternate");
        assert_eq!(both.switching, shared.switching, "room for both: every switch a pointer, as on unified memory");
        // a switch's price, not the day's total: the lane now sees a parked mind's copy and switches less when it costs more
        // (2026-11-28: 207 switches at 397 ms against 764 at 26 ms)
        let each = |r: &Report<char>| u32::try_from(r.switches).ok().filter(|n| *n > 0).map_or(Duration::ZERO, |n| r.switching / n); // map_or: a day without switches priced none
        assert!(each(&one) > each(&both) * 10, "room for one: every switch waits on a whole copy ({:?} vs {:?})", each(&one), each(&both));
    }

    // what this catches: a prefetch decision that only steps one way, or a learner that never beats the rules it
    // replaces. Three minds, room for two: a parked mind comes back through the link while another runs. The same day
    // under never-prefetch (today's synchronous copy), start-when-parked (the baseline), and the stock linear UCB
    // learning each move's lateness and early hold from its outcome.
    #[test]
    fn a_learned_prefetch_hides_copies_a_fixed_rule_pays() {
        let load = day(&[('k', 175_195), ('s', 68_583), ('a', 32_000)]);
        let five_090 = Dedicated::rtx_5090(25.0e9);
        let run_with = |algorithm| simulate(&mut steer(), &load, Day { device: &five_090, capacity: room(2 * KV), algorithm, length: DAY }).0;
        let (at_need, eager, learned) = (run_with("at-need"), run_with("baseline"), run_with("linear-ucb"));
        for (label, report) in [("at-need", &at_need), ("baseline", &eager), ("linear-ucb", &learned)] {
            println!("{label}: switching {:.2} s over {} switches, work {} tokens", report.switching.as_secs_f64(), report.switches, report.prefilled + report.decoded);
        }
        // simulated 2026-11-26 (fixture link 25 GB/s): switching 82.9 s never prefetching, 71.7 s starting each move when
        // she is parked, 68.0 s learned; the learner chose Now 345 times and AtNeed 16, from outcomes alone. What is left
        // (about 0.15 s a move) is moves the link could not start sooner, an inference not yet traced.
        assert!(eager.switching < at_need.switching, "a prefetch hides some of each copy");
        assert!(learned.switching <= eager.switching, "the learner does no worse than the best fixed rule: {:?} vs {:?}", learned.switching, eager.switching);
        assert!(learned.prefilled + learned.decoded >= eager.prefilled + eager.decoded, "and does at least as much of the day's work");
    }
}

/// A day of minds on the 5090: each her prompt, cold, then decode turns of 400 steps 20 s apart.
#[cfg(test)]
fn day(minds: &[(char, u64)]) -> Workload<char> {
    let mind = |&(mind, prompt): &(char, u64)| MindLoad {
        mind,
        need: Need { urgency: crate::component::Urgency::Want, waiting: 0 },
        changes: Vec::new(),
        step: Duration::from_millis(30),
        turn: 400,
        rest: Duration::from_secs(20),
        starts: Duration::ZERO,
        prompt,
        kv: KV,
    };
    Workload { minds: minds.iter().map(mind).collect(), switch: Duration::from_millis(26), chunk: std::num::NonZeroU64::new(2_048).unwrap_or(std::num::NonZeroU64::MIN), width: std::num::NonZeroU32::MIN } // unwrap_or: 2,048 is not zero
}

#[cfg(test)]
const KV: u64 = 8_704 << 20;
#[cfg(test)]
const DAY: Duration = Duration::from_secs(900);

/// One simulated day's setting: the device, its KV room, the prefetch algorithm by name, and how long it runs.
#[cfg(test)]
pub(crate) struct Day<'a> {
    pub device: &'a dyn Device,
    pub capacity: NonZeroU64,
    pub algorithm: &'static str,
    pub length: Duration,
}

/// A room of `bytes`, for a test's literal sizes.
#[cfg(test)]
pub(crate) fn room(bytes: u64) -> NonZeroU64 {
    NonZeroU64::new(bytes).expect("test: a room of some bytes") // expect: the test's own sizes
}

/// The lane deciding by stride, the algorithm these tests were written for.
#[cfg(test)]
pub(crate) fn steer() -> Steer<char> {
    Steer::new(crate::decide::cases::lane_stride::NAME).expect("test: stride is registered") // expect: the test's own name
}

/// Run the lane through `load` for one `day`.
#[cfg(test)]
pub(crate) fn simulate(steer: &mut Steer<char>, load: &Workload<char>, day: Day<'_>) -> (Report<char>, Trace<char>) {
    let Day { device, capacity, algorithm, length } = day;
    let bound = Duration::from_secs(1);
    let mut room = load.room(capacity, bound);
    let policy = crate::decide::cases::prefetch::algorithms().and_then(|a| a.create(algorithm)).expect("test: a registered prefetch algorithm"); // expect: the test's own names
    let mut prefetch = Decider::new(policy, crate::decide::cases::prefetch::DECISIONS);
    run(steer, load, On { device, room: &mut room, prefetch: &mut prefetch, receipts: None }, length)
}

/// One receipt onto the run's stream, when it has one.
fn publish<K: Send + Sync + 'static>(receipts: &mut Option<&mut Emitter<Receipt<K>>>, receipt: Receipt<K>) {
    if let Some(emitter) = receipts.as_mut() {
        emitter.emit(receipt);
    }
}
