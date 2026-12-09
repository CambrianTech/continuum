use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use uuid::Uuid;

use super::*;

fn incarnation(epoch: u64) -> StageIncarnation {
    StageIncarnation {
        stage: StageId::named("recall"),
        owner: OwnerId(Uuid::from_u128(7)),
        epoch,
    }
}

fn rev(topic: &'static str, through: u64) -> InputRevision {
    InputRevision {
        topic: TopicName(topic),
        through,
    }
}

// what this catches: a stage id that differs across restarts or nodes (an id parsed from or
// randomised at startup), which would break adoption of an old incarnation's obligations.
#[test]
fn a_stage_id_is_the_same_wherever_its_name_is() {
    assert_eq!(StageId::named("recall"), StageId::named("recall"));
    assert_ne!(StageId::named("recall"), StageId::named("reflex"));
}

// what this catches: a stale incarnation mutating after a newer one took over, and a fence
// that wrongly crosses stages or minds.
#[test]
fn only_a_later_incarnation_of_the_same_stage_and_mind_supersedes() {
    assert!(incarnation(1).is_superseded_by(&incarnation(2)));
    assert!(!incarnation(2).is_superseded_by(&incarnation(1)));
    assert!(!incarnation(1).is_superseded_by(&incarnation(1)));
    let other_mind = StageIncarnation {
        owner: OwnerId(Uuid::from_u128(8)),
        ..incarnation(9)
    };
    assert!(!incarnation(1).is_superseded_by(&other_mind));
}

// what this catches: triggers that choose one condition instead of composing (a stage with an
// input AND a completion AND a floor must wake on any of them), and a floor that fires early.
#[test]
fn triggers_compose_and_the_floor_is_only_a_floor() {
    let t = Triggers {
        inputs: vec![TopicName("perception")],
        completions: true,
        floor: Some(Duration::from_secs(60)),
    };
    assert!(t.fires(&[TopicName("perception")], false, Duration::ZERO));
    assert!(t.fires(&[], true, Duration::ZERO));
    assert!(t.fires(&[], false, Duration::from_secs(60)));
    assert!(!t.fires(&[TopicName("board")], false, Duration::from_secs(59)));
}

// what this catches: a late or overlapping run overwriting state derived from newer input
// (both ways: newer input publishes, older is refused, an unrelated topic is independent).
#[test]
fn an_output_from_older_input_never_overwrites_newer_state() {
    let mut published = Publication::default();
    assert_eq!(
        published.try_publish(&[rev("perception", 10)]),
        Published::Accepted
    );
    assert_eq!(
        published.try_publish(&[rev("perception", 9)]),
        Published::Stale
    );
    assert_eq!(
        published.try_publish(&[rev("perception", 12), rev("board", 3)]),
        Published::Accepted
    );
    assert_eq!(
        published.try_publish(&[rev("perception", 12), rev("board", 2)]),
        Published::Stale
    );
    assert_eq!(
        published.try_publish(&[rev("board", 3)]),
        Published::Accepted,
        "equal input republishes"
    );
}

/// A stage that does a unit of work per yield point and honours control at each.
struct Counting;

#[async_trait]
impl Stage for Counting {
    type Input = ();
    type Output = u64;
    fn id(&self) -> StageId {
        StageId::named("counting")
    }
    fn triggers(&self) -> Triggers {
        Triggers {
            inputs: vec![TopicName("numbers")],
            ..Triggers::default()
        }
    }
    fn cost(&self, _input: &[InputRevision]) -> Cost {
        Cost {
            execution: ExecutionCost::Cpu {
                measured: Some(Duration::from_millis(1)),
            },
            residency: ResidencyCost::default(),
        }
    }
    async fn run(
        &self,
        ctx: &StageContext,
        _input: &(),
        input: &[InputRevision],
    ) -> RunOutcome<u64> {
        for _ in 0..3 {
            match ctx.requested() {
                ControlRequest::Continue => {}
                ControlRequest::Yield => {
                    return RunOutcome::Stopped(StopReceipt::Yielded {
                        run: ctx.run,
                        residency_kept: ResidencyCost::default(),
                    })
                }
                ControlRequest::Cancel => {
                    return RunOutcome::Stopped(StopReceipt::Cancelled {
                        run: ctx.run,
                        committed_effects: 0,
                    })
                }
                ControlRequest::Pause => {
                    return RunOutcome::Stopped(StopReceipt::Refused {
                        run: ctx.run,
                        refusal: StopRefusal::PauseUnsupported,
                    })
                }
            }
        }
        RunOutcome::Produced(vec![(
            input.len() as u64,
            Provenance {
                by: ctx.run,
                from: input.to_vec(),
            },
        )])
    }
}

// what this catches: a stage that ignores control at its yield points, and a pause the stage
// cannot honour being reported as paused instead of refused (both ways: it runs to completion
// when left alone, and stops with the right receipt when asked).
#[tokio::test]
async fn a_stage_honours_control_with_the_receipt_that_proves_it() {
    let run = RunId {
        incarnation: incarnation(1),
        seq: 1,
    };
    let input = [rev("numbers", 4)];
    let (tx, rx) = tokio::sync::watch::channel(ControlRequest::Continue);
    let ctx = StageContext { run, control: rx };
    match Counting.run(&ctx, &(), &input).await {
        RunOutcome::Produced(out) => assert_eq!(
            out[0].1,
            Provenance {
                by: run,
                from: input.to_vec()
            }
        ),
        other => panic!("left alone it completes: {other:?}"), // test: the assertion failing loudly
    }
    tx.send(ControlRequest::Yield)
        .expect("test: the receiver is alive"); // test: a fixture step that must succeed
    assert!(matches!(
        Counting.run(&ctx, &(), &input).await,
        RunOutcome::Stopped(StopReceipt::Yielded { .. })
    ));
    tx.send(ControlRequest::Pause)
        .expect("test: the receiver is alive"); // test: a fixture step that must succeed
    assert!(matches!(
        Counting.run(&ctx, &(), &input).await,
        RunOutcome::Stopped(StopReceipt::Refused {
            refusal: StopRefusal::PauseUnsupported,
            ..
        })
    ));
}

/// A stage that echoes its input, or panics when asked to.
struct Echo;

#[async_trait]
impl Stage for Echo {
    type Input = i64;
    type Output = i64;
    fn id(&self) -> StageId {
        StageId::named("echo")
    }
    fn triggers(&self) -> Triggers {
        Triggers {
            inputs: vec![TopicName("numbers")],
            ..Triggers::default()
        }
    }
    fn cost(&self, _revisions: &[InputRevision]) -> Cost {
        Cost {
            execution: ExecutionCost::Cpu {
                measured: Some(Duration::from_millis(1)),
            },
            residency: ResidencyCost::default(),
        }
    }
    async fn run(
        &self,
        ctx: &StageContext,
        input: &i64,
        revisions: &[InputRevision],
    ) -> RunOutcome<i64> {
        assert!(*input >= 0, "test: a negative input panics the run"); // test: the deliberate panic under test
        RunOutcome::Produced(vec![(
            *input,
            Provenance {
                by: ctx.run,
                from: revisions.to_vec(),
            },
        )])
    }
}

async fn published(runner: &StageRunner<Echo>, want: i64) -> PublishedOutput<i64> {
    let mut sub = runner.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let latest = sub.borrow_and_update().latest.clone();
            if let Some(out) = latest {
                if out.output == want {
                    return out;
                }
            }
            sub.changed().await.expect("test: the runner is alive"); // test: a fixture step that must succeed
        }
    })
    .await
    .expect("test: the output is published in time") // test: the assertion failing loudly
}

// what this catches: a stage's output landing without provenance, or a late output derived from
// older input replacing a newer one (the deferred lane's stale-finding guard, now the one rule).
#[tokio::test]
async fn the_runner_publishes_with_provenance_and_refuses_older_input() {
    let runner = StageRunner::spawn(Arc::new(Echo), incarnation(1));
    runner.submit(5, vec![rev("numbers", 5)]);
    let out = published(&runner, 5).await;
    assert_eq!(out.provenance.from, vec![rev("numbers", 5)]);
    assert_eq!(out.provenance.by.incarnation, incarnation(1));
    runner.submit(3, vec![rev("numbers", 3)]); // older input, arriving late
    runner.submit(9, vec![rev("numbers", 9)]);
    assert_eq!(
        published(&runner, 9).await.provenance.from,
        vec![rev("numbers", 9)]
    );
    assert_eq!(
        runner.latest().map(|o| o.output),
        Some(9),
        "the older input never replaced the newer"
    );
}

// what this catches: a stage whose backend keeps failing taking the mind down, or losing its last
// good output; both ways: a panic is survived, and three in a row quarantine it on its last good.
#[tokio::test]
async fn a_panicking_stage_is_quarantined_on_its_last_good_output() {
    let runner = StageRunner::spawn(Arc::new(Echo), incarnation(1));
    runner.submit(1, vec![rev("numbers", 1)]);
    published(&runner, 1).await;
    for (n, through) in [(-1, 2), (-2, 3), (-3, 4)] {
        runner.submit(n, vec![rev("numbers", through)]);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    runner.submit(7, vec![rev("numbers", 5)]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        runner.latest().map(|o| o.output),
        Some(1),
        "quarantined: serves its last good, runs no more"
    );
}

// what this catches: a caller's inline run (an addressed turn's orienting response, a cold
// start) publishing around the one rule: it lands like a background run, and an inline run on
// input older than what is published is refused (both ways).
#[tokio::test]
async fn an_inline_run_publishes_under_the_same_rule() {
    let runner = StageRunner::spawn(Arc::new(Echo), incarnation(1));
    assert_eq!(
        runner.run_inline(&4, &[rev("numbers", 4)]).await,
        Ran::Produced {
            accepted: vec![4],
            refused: 0
        }
    );
    assert_eq!(runner.latest().map(|o| o.output), Some(4));
    assert_eq!(
        runner.run_inline(&2, &[rev("numbers", 2)]).await,
        Ran::Produced {
            accepted: vec![],
            refused: 1
        },
        "older input refused inline too, and the refusal is reported"
    );
    assert_eq!(runner.latest().map(|o| o.output), Some(4));
    runner.submit(6, vec![rev("numbers", 6)]);
    assert_eq!(
        published(&runner, 6).await.provenance.by.seq,
        3,
        "inline and background runs share one sequence"
    );
}

// what this catches: the publication compare-and-set and the visible output separating, so two
// publishers accept in one order and become visible in the other (Codex at f5611b59). Many
// concurrent inline publishers in a fixed shuffled order: the visible output never moves
// backwards and ends on the newest input.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_publishers_never_expose_an_older_output() {
    let runner = Arc::new(StageRunner::spawn(Arc::new(Echo), incarnation(1)));
    let mut watcher = runner.subscribe();
    let seen = tokio::spawn(async move {
        let mut high = 0i64;
        while watcher.changed().await.is_ok() {
            let now = watcher
                .borrow_and_update()
                .latest
                .as_ref()
                .map_or(0, |o| o.output);
            assert!(
                now >= high,
                "visible output moved backwards: {high} -> {now}"
            );
            high = now;
            if high == 200 {
                break;
            }
        }
        high
    });
    let mut order: Vec<i64> = (1..=200).collect();
    order.reverse();
    order.rotate_left(73);
    let runs: Vec<_> = order
        .into_iter()
        .map(|n| {
            let runner = Arc::clone(&runner);
            tokio::spawn(async move { runner.run_inline(&n, &[rev("numbers", n as u64)]).await })
        })
        .collect();
    for run in runs {
        run.await.expect("test: a publisher task completes"); // test: a fixture step that must succeed
    }
    assert_eq!(runner.latest().map(|o| o.output), Some(200));
    let high = tokio::time::timeout(Duration::from_secs(2), seen)
        .await
        .expect("test: the watcher sees the newest in time"); // test: the assertion failing loudly
    assert_eq!(high.expect("test: the watcher completes"), 200); // test: the assertion failing loudly
}

// what this catches: an inline run escaping the panic boundary the background path has (Codex
// at f5611b59): an inline panic is caught, counts toward the one quarantine, and a quarantined
// stage refuses inline runs too.
#[tokio::test]
async fn an_inline_panic_is_caught_and_counts_toward_the_quarantine() {
    let runner = StageRunner::spawn(Arc::new(Echo), incarnation(1));
    for (n, consecutive) in [(-1, 1), (-2, 2), (-3, 3)] {
        assert_eq!(
            runner.run_inline(&n, &[rev("numbers", 1)]).await,
            Ran::Panicked { consecutive }
        );
    }
    assert_eq!(
        runner.run_inline(&5, &[rev("numbers", 5)]).await,
        Ran::Quarantined
    );
    assert_eq!(runner.latest(), None, "nothing was ever published");
}

/// The act graph's dataflow: produced-once artifacts and the stage that runs on them.
mod dataflow {
    use super::*;

    const WARM: TopicName = TopicName("test/prefix.warm");
    const RESULT: TopicName = TopicName("test/tool.result");

    // what this catches: a consumer that waits forever on a producer that is gone (its task
    // panicked, was cancelled, or returned without delivering): the drop is the event.
    #[tokio::test]
    async fn a_dropped_producer_settles_abandoned_and_wakes_its_waiter() {
        let (produces, mut subscribes) = artifact::<u32, &'static str>(WARM);
        let waiter = tokio::spawn(async move { subscribes.settled().await.settled });
        drop(produces);
        assert!(matches!(waiter.await, Ok(Settled::Abandoned)));
    }

    // what this catches: a consumer that arrives after the producer finished must not wait, and
    // must be told the overlap was complete (the prefill-during-tool receipt reads this).
    #[tokio::test]
    async fn a_consumer_after_the_settle_waits_for_nothing() {
        let (produces, mut subscribes) = artifact::<u32, &'static str>(WARM);
        produces.produce(7);
        let met = subscribes.settled().await;
        assert_eq!(met.arrival, Arrival::AlreadySettled);
        assert!(matches!(met.settled, Settled::Ready(v) if *v == 7));
    }

    // what this catches: a typed failure flattened into "absent": the consumer must be able to
    // match on why the producer could not deliver.
    #[tokio::test]
    async fn a_failure_reaches_every_subscriber_typed() {
        let (produces, subscribes) = artifact::<u32, &'static str>(WARM);
        let mut second = subscribes.clone();
        produces.fail("refused");
        assert!(
            matches!(second.settled().await.settled, Settled::Failed(why) if *why == "refused")
        );
        assert!(matches!(subscribes.now(), Some(Settled::Failed(_))));
    }

    // what this catches: a handoff that copies, or that hangs when its producer is dropped.
    #[tokio::test]
    async fn a_handoff_moves_its_value_and_an_abandoned_one_says_so() {
        let (produces, consumer) = handoff::<Vec<u8>, &'static str>(WARM);
        produces.hand_over(vec![1, 2]);
        assert!(matches!(consumer.settled().await.settled, Settled::Ready(v) if v == vec![1, 2]));
        let (produces, consumer) = handoff::<Vec<u8>, &'static str>(WARM);
        drop(produces);
        assert!(matches!(
            consumer.settled().await.settled,
            Settled::Abandoned
        ));
    }

    struct Joins;

    #[async_trait]
    impl DependentStage for Joins {
        type Inputs = (Subscribes<u32, &'static str>, Subscribes<u32, &'static str>);
        type Produces = u32;
        type Fails = &'static str;
        fn produces(&self) -> TopicName {
            TopicName("test/joined")
        }
        async fn run(self, inputs: <Self::Inputs as Inputs>::Settled) -> Result<u32, &'static str> {
            let (result, warm) = inputs;
            let Settled::Ready(result) = result.settled else {
                return Err("no result");
            };
            // The optional input degrades: absent or failed, the stage still runs.
            let warm = match warm.settled {
                Settled::Ready(warm) => *warm,
                Settled::Failed(_) | Settled::Abandoned => 0,
            };
            Ok(*result + warm)
        }
    }

    // what this catches: a dependent stage that runs before its LAST input settles (a stage
    // ordered by hand instead of by its data), or that hangs when an optional input fails.
    // Event order only: no timing is asserted.
    #[tokio::test]
    async fn a_dependent_stage_runs_only_once_every_input_has_settled() {
        let (result, result_in) = artifact::<u32, &'static str>(RESULT);
        let (warm, warm_in) = artifact::<u32, &'static str>(WARM);
        let mut joined = spawn_when_ready(Joins, (result_in, warm_in));
        result.produce(40);
        tokio::task::yield_now().await;
        assert!(joined.now().is_none(), "it ran with one input still open");
        warm.produce(2);
        assert!(matches!(joined.settled().await.settled, Settled::Ready(v) if *v == 42));

        let (result, result_in) = artifact::<u32, &'static str>(RESULT);
        let (warm, warm_in) = artifact::<u32, &'static str>(WARM);
        let mut joined = spawn_when_ready(Joins, (result_in, warm_in));
        warm.fail("superseded");
        result.produce(40);
        assert!(matches!(joined.settled().await.settled, Settled::Ready(v) if *v == 40));
    }
}

/// State and stream topics: the CBAR half of the substrate a persona's parts run on (5.7).
mod topics {
    use super::*;
    use crate::{spawn_stage, Capacity, Qos, Stage};
    use tokio::sync::{mpsc, Semaphore};

    /// A worker that reports each revision it is handed, and handles one only when the test
    /// releases it (so a test can hold it busy).
    struct Listener {
        seen: mpsc::UnboundedSender<u64>,
        gate: Arc<Semaphore>,
    }

    struct Seen(u64);

    impl From<Snapshot<u64>> for Seen {
        fn from(snapshot: Snapshot<u64>) -> Self {
            Seen(*snapshot.value)
        }
    }

    impl From<Event<u64>> for Seen {
        fn from(event: Event<u64>) -> Self {
            Seen(*event.value)
        }
    }

    impl Stage for Listener {
        type Input = Seen;
        const QOS: Qos = Qos::Work;
        async fn handle(&mut self, input: Seen) {
            if let Ok(permit) = self.gate.acquire().await {
                permit.forget();
            }
            assert!(
                self.seen.send(input.0).is_ok(),
                "the test reads every value its part is handed"
            );
        }
    }

    fn part(
        open: bool,
    ) -> (
        crate::StageInput<Seen>,
        crate::StageWorker<Seen>,
        mpsc::UnboundedReceiver<u64>,
        Arc<Semaphore>,
    ) {
        let (seen, rx) = mpsc::unbounded_channel();
        let gate = Arc::new(Semaphore::new(if open {
            Semaphore::MAX_PERMITS
        } else {
            0
        }));
        let (input, worker) = spawn_stage(
            Listener {
                seen,
                gate: Arc::clone(&gate),
            },
            Capacity::granted(std::num::NonZeroUsize::MIN),
        );
        (input, worker, rx, gate)
    }

    fn by() -> Provenance {
        Provenance {
            by: RunId {
                incarnation: incarnation(1),
                seq: 1,
            },
            from: Vec::new(),
        }
    }

    // what this catches: a part woken by polling a state, or replaying every intermediate value of
    // something only the latest of matters (her dial, an activity's view). Attached, it is handed
    // the current value, then each change; changes made while it is busy coalesce into the newest;
    // and when the publisher goes away the part's worker ends with it.
    #[tokio::test]
    async fn a_state_wakes_its_part_with_the_newest_value_and_ends_with_its_publisher() {
        let (mut publisher, reader) = state::<u64>(TopicName("her/dial"));
        assert!(reader.latest().is_none(), "nothing published yet");
        assert_eq!(publisher.publish(1, by()).through, 1);
        let (input, worker, mut seen, gate) = part(false);
        reader.clone().attach(&input);
        drop(input); // the delivery holds the only other handle: the part ends with its publisher
        gate.add_permits(1);
        assert_eq!(
            seen.recv().await,
            Some(1),
            "handed the current value on attach"
        );
        // Busy: the part holds no permit while 2, 3 and 4 are published.
        for value in 2..=4 {
            publisher.publish(value, by());
        }
        gate.add_permits(Semaphore::MAX_PERMITS - 1);
        let mut after = Vec::new();
        drop(publisher);
        while let Some(value) = seen.recv().await {
            after.push(value);
        }
        assert_eq!(after.last(), Some(&4), "the newest value always arrives");
        assert!(after.len() < 3, "intermediate values coalesce: {after:?}");
        assert_eq!(reader.latest().map(|s| s.revision.through), Some(4));
        assert!(
            worker.join().await.is_ok(),
            "the part ends with its last producer"
        );
    }

    // what this catches: one subscriber holding back the producer and every other subscriber (the
    // room feed stalled for every resident behind the slowest one's senses, 2026-11-22). An emit never
    // waits; a fast part gets every event in order while a slow one is busy; the slow one, a whole
    // window behind, keeps the newest events and sees the gap in their revisions; a stopped
    // subscriber is let go.
    #[tokio::test]
    async fn a_slow_subscriber_never_holds_the_producer_or_another_subscriber() {
        let (mut emitter, subscribe) = stream::<u64>(TopicName("her/percepts"));
        let (fast_in, _fast, mut fast, _) = part(true);
        let (slow_in, _slow, mut slow, slow_gate) = part(false);
        let (gone_in, gone, _, _) = part(true);
        // Each consumer sizes its own window: the fast one holds the whole burst, the slow one 4.
        let burst = std::num::NonZeroUsize::MIN.saturating_add(31);
        let window = std::num::NonZeroUsize::MIN.saturating_add(3);
        subscribe.attach(&fast_in, burst);
        subscribe.attach(&slow_in, window);
        subscribe.attach(&gone_in, window);
        gone.stop();
        // Twenty emits while the slow part takes nothing: each returns at once (emit is not async).
        for value in 1..=20 {
            assert_eq!(emitter.emit(value).through, value);
        }
        for expected in 1..=20 {
            assert_eq!(
                fast.recv().await,
                Some(expected),
                "the fast part is handed every event, in order, while the slow one is busy"
            );
        }
        slow_gate.add_permits(Semaphore::MAX_PERMITS);
        let mut got = Vec::new();
        while got.last() != Some(&20) {
            match slow.recv().await {
                Some(value) => got.push(value),
                None => break,
            }
        }
        assert_eq!(got.last(), Some(&20), "the slow part ends on the newest");
        assert!(got.windows(2).all(|w| w[0] < w[1]), "in order: {got:?}");
        assert!(
            got.len() < 20,
            "a part a whole window behind lost its oldest, visible as a gap: {got:?}"
        );
    }

    // what this catches: a window fixed at wiring, so a consumer whose budget changed (a capture
    // writer granted less disk) must re-wire or hold too much. Resized live, a smaller window keeps
    // only the newest of what it held and of what comes after; a larger one holds more again.
    #[tokio::test]
    async fn a_window_resized_live_keeps_the_newest() {
        let (mut emitter, subscribe) = stream::<u64>(TopicName("her/percepts"));
        let (slow_in, _slow, mut slow, slow_gate) = part(false);
        let resize = subscribe.attach(&slow_in, std::num::NonZeroUsize::MIN.saturating_add(9)); // holds 10
        for value in 1..=8 {
            emitter.emit(value);
        }
        resize.resize(std::num::NonZeroUsize::MIN.saturating_add(1)); // holds 2: drops the oldest now
        for value in 9..=12 {
            emitter.emit(value);
        }
        slow_gate.add_permits(Semaphore::MAX_PERMITS);
        let mut got = Vec::new();
        while got.last() != Some(&12) {
            match slow.recv().await {
                Some(value) => got.push(value),
                None => break,
            }
        }
        assert_eq!(got.last(), Some(&12), "it ends on the newest");
        assert!(
            got.iter().filter(|v| **v >= 9).count() <= 4,
            "after the shrink it keeps only the newest: {got:?}"
        );
        assert!(
            got.len() < 12,
            "the shrink and the smaller window let the oldest go: {got:?}"
        );
    }
}
