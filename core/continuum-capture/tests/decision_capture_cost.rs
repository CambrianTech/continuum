//! What capturing the lane's decisions costs the driver thread (Codex on c79ed4ffaf: benchmark disabled, enabled and
//! saturated; p95/p99). Its own test binary, because the node capture writer is one per process.
//!
//! what this catches: a capture whose per-decision cost on the thread the GPU waits on grows past what the lane can
//! spend (THE-LANE-ON-SAGE.md: the GPU never waits on the CPU). It prints the receipts; the live node's step time and
//! acts/hour, before and after, are the gate.
#![cfg(feature = "stress-tests")]

use std::sync::Arc;
use std::time::{Duration, Instant};

use continuum_capture::capture_writer::{start_node, Delivery};
use continuum_capture::decision_frames::{DecisionFrames, LANE_OWNER, WINDOW};
use continuum_kernel::system_resources::disk_reporters::TrackedDir;
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::component::Urgency;
use continuum_sage::decide::cases::lane::{self, Lane, Mind, Outcome, Phase, Situation};
use continuum_sage::decide::{Decided, Decider, Measured};

const DECISIONS: usize = 20_000;

fn mind(n: u128) -> Mind<PersonaId> {
    use continuum_sage::decide::cases::lane_history::{LaneHistory, Views};
    let history = LaneHistory::new(Views::default());
    let mut mind = history.mind(lane::Seen {
        mind: PersonaId(uuid::Uuid::from_u128(n)), urgency: Urgency::Urgent,
        waited: Duration::from_millis(100 * n as u64), deadline: Some(Urgency::act_bound()),
        phase: Phase::Decode, held: Duration::ZERO,
    }, continuum_sage::decide::Fraction::HALF);
    mind.request = Some(lane::Request(n.to_le_bytes()));
    mind
}

/// Per-decision time of the lane's decider (decide, then its outcome) over `DECISIONS`, each followed by `step` of the
/// driver thread's own work (busy, as the thread is while a step runs), so the writer may keep up.
fn run(capture: Option<continuum_sage::decide::capture::Sink<Lane<PersonaId>>>, step: Duration) -> Vec<Duration> {
    let policy = lane::algorithms::<PersonaId>().and_then(|a| a.create(lane::SERVING)).expect("bench: the serving lane algorithm"); // expect: registered by name
    let mut decider: Decider<Lane<PersonaId>> = match capture {
        Some(sink) => Decider::new(policy, lane::DECISIONS).capturing(&sink),
        None => Decider::new(policy, lane::DECISIONS),
    };
    let situation = Situation { running: Some(mind(0)), ready: (1..4).map(mind).collect(), batch_width: 1, batch_tokens: 2_048, background_owed: false };
    let member = lane::Member {
        stream: mind(0).mind, request: lane::Request([0; 16]), at: 37, phase: lane::StepPhase::Decode,
        applied: 1, emitted: 1, bound: false, end: lane::StepEnd::Continues,
    };
    let outcome = Outcome { members: vec![member], tokens: Measured::Value(1), engine: Duration::from_millis(25), waited: lane::Waited::Bounded { wait: Duration::from_millis(400), bound: Urgency::act_bound() }, switching: Duration::ZERO, served: Measured::Value(0.01) };
    let mut times = Vec::with_capacity(DECISIONS);
    for _ in 0..DECISIONS {
        let outcome = outcome.clone();
        let started = Instant::now();
        if let Decided::Act(id, _) = decider.decide(&situation, &[]) {
            let _closed = decider.outcome(id, outcome);
        }
        times.push(started.elapsed());
        let working = Instant::now();
        while working.elapsed() < step {
            std::hint::spin_loop();
        }
    }
    times.sort();
    times
}

fn report(mode: &str, times: &[Duration]) {
    let at = |q: f64| times[((times.len() as f64 * q) as usize).min(times.len() - 1)];
    println!("{mode:>10}: p50 {:>8.2?}  p95 {:>8.2?}  p99 {:>8.2?}  max {:>8.2?}  ({} decisions)", at(0.50), at(0.95), at(0.99), times[times.len() - 1], times.len());
}

#[test]
fn what_capturing_the_lanes_decisions_costs_the_driver_thread() {
    report("off", &run(None, Duration::ZERO));
    // no node writer yet: every reservation is refused, the frame dropped and counted
    report("refused", &run(Some(Arc::new(DecisionFrames::new(Delivery::Node, LANE_OWNER, WINDOW)) as continuum_sage::decide::capture::Sink<Lane<PersonaId>>), Duration::ZERO));
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("bench: runtime"); // expect: a runtime builds
    let dir = tempfile::tempdir().expect("bench: dir"); // expect: a temp dir
    runtime.block_on(async { start_node(continuum_capture::capture_writer::Classes { external: TrackedDir::new("decision-cost-external", dir.path().join("external")).writer(), prompts: TrackedDir::new("decision-cost-prompts", dir.path().join("prompts")).writer(), decisions: TrackedDir::new("decision-cost", dir.path().join("decisions")).writer() }) });
    let _held = runtime.enter();
    // a writer keeping up: a decision every 200 us of the driver's own work (a decode step is ~25 ms: denser than the lane)
    report("paced", &run(Some(Arc::new(DecisionFrames::new(Delivery::Node, LANE_OWNER, WINDOW)) as continuum_sage::decide::capture::Sink<Lane<PersonaId>>), Duration::from_micros(200)));
    report("paced pk", &run(Some(Arc::new(continuum_capture::decision_frames::PackedFrames(DecisionFrames::new(Delivery::Node, LANE_OWNER, WINDOW))) as continuum_sage::decide::capture::Sink<Lane<PersonaId>>), Duration::from_micros(200)));
    // saturated: as fast as the decider runs, the writer falling behind
    report("burst", &run(Some(Arc::new(DecisionFrames::new(Delivery::Node, LANE_OWNER, WINDOW)) as continuum_sage::decide::capture::Sink<Lane<PersonaId>>), Duration::ZERO));
    report("burst pk", &run(Some(Arc::new(continuum_capture::decision_frames::PackedFrames(DecisionFrames::new(Delivery::Node, LANE_OWNER, WINDOW))) as continuum_sage::decide::capture::Sink<Lane<PersonaId>>), Duration::ZERO));
}
