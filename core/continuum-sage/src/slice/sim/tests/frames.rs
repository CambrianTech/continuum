//! The frame in the lane's simulator (ONE-FRAME-ONE-MEMORY.md, cutover step 3): minds' decode rows composed into one
//! dispatch against the one-stream incumbent, and the frames' receipts through a real subscription.

use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::component::{Need, Urgency};
use continuum_flow::dataflow::{stream, InputRevision};
use crate::decide::Decider;
use crate::frame::device::Unified;
use crate::frame::{Receipt, FRAMES};
use crate::slice::sim::{run, MindLoad, On, Report, Workload};
use crate::{Policy, Slicer};
use continuum_flow::{spawn_stage, Capacity, Qos, Stage};

const M5: Unified = Unified::M5_AT_64K;

fn mind(name: char, step: Duration) -> MindLoad<char> {
    MindLoad {
        mind: name,
        need: Need { urgency: Urgency::Want, waiting: 0 },
        changes: Vec::new(),
        step,
        turn: u64::MAX,
        rest: Duration::ZERO,
        starts: Duration::ZERO,
        prompt: 0,
        kv: 0,
    }
}

fn load(minds: &[char], width: u32) -> Workload<char> {
    Workload {
        minds: minds.iter().map(|&m| mind(m, Duration::from_millis(20))).collect(),
        switch: Duration::from_millis(26),
        chunk: NonZeroU64::MIN,
        width: NonZeroU32::new(width).unwrap_or(NonZeroU32::MIN), // unwrap_or: the tests pass widths of one or more
    }
}

fn simulate(load: &Workload<char>, length: Duration, receipts: Option<&mut continuum_flow::dataflow::Emitter<Receipt<char>>>) -> Report<char> {
    let mut slicer = Slicer::new(Policy { wait_bound: Duration::from_secs(1), smoothing: 0.25 });
    let mut room = load.room(NonZeroU64::MAX, Duration::from_secs(1));
    let policy = crate::decide::cases::prefetch::algorithms().and_then(|a| a.create("baseline")).expect("test: the baseline prefetch"); // expect: a registered name
    let mut prefetch = Decider::new(policy, crate::decide::cases::prefetch::DECISIONS);
    run(&mut slicer, load, On { device: &M5, room: &mut room, prefetch: &mut prefetch, receipts }, length).0
}

/// Decode tokens per second of lane time (decoding and switching).
fn tokens_per_s(report: &Report<char>) -> f64 {
    report.decoded as f64 / (report.decoding + report.switching).as_secs_f64().max(f64::MIN_POSITIVE)
}

// what this catches: composing minds' decode rows that buys nothing, or costs a mind her bound. Four minds decoding
// on the M5's measured gain (four in one step, 67.1 -> 141.6 tok/s): one stream steps them one at a time, as the Core
// did; four streams compose them into one dispatch. More tokens per second of lane time, and no mind waits longer.
#[test]
fn composing_decode_rows_raises_throughput_and_keeps_every_mind_inside_her_bound() {
    let minds = ['a', 'b', 'c', 'd'];
    let one = simulate(&load(&minds, 1), Duration::from_secs(60), None);
    let four = simulate(&load(&minds, 4), Duration::from_secs(60), None);
    let gain = tokens_per_s(&four) / tokens_per_s(&one);
    println!("frame: one stream {:.1} tok/s worst wait {:?}; four streams {:.1} tok/s worst wait {:?}; {gain:.2}x", tokens_per_s(&one), one.worst(), tokens_per_s(&four), four.worst());
    assert!(one.deferred == 0 && four.deferred == 0 && one.broken.is_empty() && four.broken.is_empty(), "every frame ran to the end: none deferred, no leaf broke");
    assert!(gain > 1.5, "four streams {:.1} tok/s against one {:.1} tok/s: {gain:.2}x", tokens_per_s(&four), tokens_per_s(&one));
    assert!(four.worst() <= one.worst(), "composed worst wait {:?} against one stream's {:?}", four.worst(), one.worst());
    assert!(four.worst().is_none_or(|w| w <= Duration::from_secs(1)), "a mind waited {:?}", four.worst());
}

// what this catches: a frame's receipts lost, duplicated or out of order on their way to a reader (Codex on
// e3a5642cb3). Through a real subscription, every frame is Built, then Landed, then one Gave per entry, frames in
// order, each exactly once, at consecutive revisions.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_frames_receipts_reach_a_subscriber_once_each_in_order() {
    struct Recorder(Arc<Mutex<Vec<(InputRevision, Receipt<char>)>>>);
    impl Stage for Recorder {
        type Input = continuum_flow::dataflow::Event<Receipt<char>>;
        const QOS: Qos = Qos::Work;
        async fn handle(&mut self, event: Self::Input) {
            self.0.lock().unwrap_or_else(|e| e.into_inner()).push((event.revision, (*event.value).clone())); // test: plain data
        }
    }
    let (mut emitter, subscribe) = stream::<Receipt<char>>(FRAMES);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (input, worker) = spawn_stage(Recorder(Arc::clone(&seen)), Capacity::granted(NonZeroUsize::new(64).expect("test: sixty-four"))); // expect: not zero
    let window = subscribe.attach(&input, NonZeroUsize::new(1 << 16).expect("test: a window wider than the run")); // expect: not zero
    let report = simulate(&load(&['a', 'b', 'c'], 3), Duration::from_secs(2), Some(&mut emitter));
    // the run is over: every producer leaves, and the worker ends once it has handled everything it accepted, so the
    // wait is the stage's own end, never a bounded poll
    drop((emitter, subscribe, window, input));
    worker.join().await.expect("test: the recorder ends"); // expect: its handler does not panic
    let expected = report.steps as usize * 2 + report.decoded as usize; // Built and Landed per frame, one Gave per row
    let seen = seen.lock().unwrap_or_else(|e| e.into_inner()).clone(); // test: plain data
    assert_eq!(seen.len(), expected, "every receipt arrived, none twice");
    for (at, (revision, _)) in seen.iter().enumerate() {
        assert_eq!(revision.through, at as u64 + 1, "consecutive revisions: nothing skipped");
    }
    let (mut frame, mut gave_left) = (0u64, 0usize);
    for (_, receipt) in &seen {
        match receipt {
            Receipt::Built { frame: built, entries } => {
                assert_eq!((*built, gave_left), (frame + 1, 0), "a frame is built after the last one gave everything");
                frame = *built;
                gave_left = entries.len();
            }
            Receipt::Landed { frame: landed, .. } => assert_eq!(*landed, frame, "a frame lands after it is built"),
            Receipt::Gave { frame: gave, .. } => {
                assert_eq!(*gave, frame, "an entry gives in its own frame");
                gave_left -= 1;
            }
        }
    }
}
