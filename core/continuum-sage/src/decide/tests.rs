mod switch_cost;

use std::num::NonZeroUsize;
use std::time::{Duration, Instant};

use super::cases::lane::{self, Lane, Mind, Phase};
use super::cases::{placement, volume};
use super::*;

/// The engine's batch the step-sizing tests hold a step to: 4,096 tokens.
const BATCH: std::num::NonZeroU64 = std::num::NonZeroU64::MIN.saturating_add(4_095);
use crate::component::Urgency;
use continuum_flow::dataflow::{InputRevision, TopicName};

/// A use case written only in this test: nothing in `decide` knows it.
#[derive(Debug, Clone, Copy)]
struct Thermostat;

impl UseCase for Thermostat {
    type Situation = f64;
    type Action = i8;
    type Outcome = f64;
    const NAME: &'static str = "thermostat";

    fn envelope(degrees: &f64, admissible: &mut Vec<i8>) -> Gate<i8> {
        if *degrees > 90.0 {
            return Gate::Forced(-1);
        }
        admissible.extend([0, 1, -1]);
        Gate::Choose
    }

    fn constraint(degrees: &f64) -> Option<Violation> {
        (*degrees > 100.0).then_some(Violation { constraint: "boiling", measured: *degrees, limit: 100.0 })
    }
}

/// A second policy for it, also written only here: it warms, and remembers every outcome it learned,
/// in the order it learned them, so replay can be checked against what it saw live.
#[derive(Default)]
struct Warmer {
    learned: Vec<u64>,
}

impl Policy<Thermostat> for Warmer {
    fn id(&self) -> PolicyId {
        PolicyId { name: "warmer", parameters: self.learned.len() as u64 }
    }
    fn choose(&mut self, _: &f64, admissible: &[i8]) -> Choice {
        Choice { expected: Some(1.0), ..Choice::wanted_or_envelopes_first(admissible, &1) }
    }
    fn learn(&mut self, record: &Record<Thermostat>) {
        self.learned.push(record.id.0);
    }
}

fn read(through: u64) -> Vec<InputRevision> {
    vec![InputRevision { topic: TopicName("test/degrees"), through }]
}

fn capacity(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("test: nonzero") // expect: the test's own precondition
}

// what this catches: the design test (THE-LANE-ON-SAGE.md). A use case added without editing any
// policy runs under the generic Baseline; its envelope forces; its records name what they read and
// close with their outcome; a broken constraint is named; a decision closes once.
#[test]
fn a_new_use_case_runs_unedited_under_the_baseline() {
    let mut decider: Decider<Thermostat> = Decider::new(Box::new(Baseline), capacity(8));
    let Decided::Act(calm, action) = decider.decide(&70.0, &read(1)) else { panic!("test: calm acts") };
    assert_eq!(action, 0, "the baseline takes the first admissible action");
    let Decided::Act(hot, forced) = decider.decide(&95.0, &read(2)) else { panic!("test: hot acts") };
    assert_eq!(forced, -1, "the envelope forces, whatever the policy");
    let closed = decider.outcome(hot, 101.0).expect("test: an open decision closes"); // expect: the test's own precondition
    assert_eq!(closed.violation.map(|v| v.constraint), Some("boiling"));
    assert!(matches!(closed.verdict, Verdict::Forced(-1)) && closed.read == read(2));
    assert!(decider.outcome(calm, 70.5).is_some());
    assert!(decider.outcome(calm, 70.5).is_none(), "a decision closes once");
    assert_eq!(decider.records().map(|r| r.id).collect::<Vec<_>>(), vec![calm, hot], "records in the order decided");
}

// what this catches (Codex on #6278): the record ring overwriting an open decision on wrap, so its late
// outcome vanishes before its constraint is checked and the policy learns. With one slot: A is open, B
// is refused as Full until A's outcome arrives, A is graded and learned once, then B decides.
#[test]
fn an_open_decision_is_never_overwritten_and_its_late_outcome_is_still_graded() {
    let mut decider: Decider<Thermostat> = Decider::new(Box::new(Warmer::default()), capacity(1));
    let Decided::Act(a, _) = decider.decide(&70.0, &read(1)) else { panic!("test: a acts") };
    assert_eq!(decider.decide(&71.0, &read(2)), Decided::Full { open: a }, "the only slot holds an open decision");
    let graded = decider.outcome(a, 101.0).expect("test: a's late outcome closes it"); // expect: the test's own precondition
    assert_eq!(graded.violation.map(|v| v.constraint), Some("boiling"), "its constraint is still checked");
    assert!(matches!(decider.decide(&71.0, &read(2)), Decided::Act(..)), "the slot is free once a closed");
    assert!(decider.outcome(a, 70.0).is_none(), "a is graded once");
}

// what this catches (Codex on #6278): replay that hands a learning policy outcomes in completion order
// as if they were issue order, or never calls learn, so a stateful policy differs from live even on the
// same actions. A and B overlap: A is decided, then B; B's outcome arrives before A's. Live, the policy
// learned B then A, and chose B before learning anything; replay must reproduce exactly that, and an
// action it did not take gets no outcome.
#[test]
fn replay_hands_a_learning_policy_the_live_order_of_choices_and_outcomes() {
    let mut live: Decider<Thermostat> = Decider::new(Box::new(Warmer::default()), capacity(8));
    let Decided::Act(a, _) = live.decide(&70.0, &read(1)) else { panic!("test: a acts") };
    let Decided::Act(b, _) = live.decide(&71.0, &read(2)) else { panic!("test: b acts") };
    assert!(live.outcome(b, 71.5).is_some());
    assert!(live.outcome(a, 70.5).is_some());
    let Decided::Act(c, _) = live.decide(&95.0, &read(3)) else { panic!("test: c acts") };

    let mut again = Warmer::default();
    // each record with the situation it was decided in, as a capture keeps it
    let situations = [70.0, 71.0, 95.0];
    let recorded = || situations.iter().zip(live.records());
    let replayed = replay(recorded(), &mut again);
    assert_eq!(again.learned, vec![b.0, a.0], "learned in the order the outcomes arrived");
    let by_id = |id| replayed.iter().find(|r| r.id == id).expect("test: replayed"); // expect: the test's own precondition
    assert_eq!((by_id(a).chosen, by_id(a).outcome), (Some(1), Some(70.5)));
    assert_eq!((by_id(c).chosen, by_id(c).outcome), (Some(-1), None), "c is still open: no outcome");

    let mut baseline = Baseline;
    let other = replay(recorded(), &mut baseline);
    let a_other = other.iter().find(|r| r.id == a).expect("test: replayed"); // expect: the test's own precondition
    assert_eq!((a_other.recorded, a_other.chosen, a_other.outcome), (Some(1), Some(0), None), "a different action has no observed outcome");
}

/// A cost measured of her.
fn hers<T: Copy>(value: T) -> Known<T> {
    Known::new(value, Basis::Hers)
}

/// A cost on a Core that has measured nothing.
fn initial<T: Copy>(value: T) -> Known<T> {
    Known::new(value, Basis::Initial)
}

/// What the executor knows of mind `id`: a decoding mind with a bound, not waiting.
fn seen(id: u8) -> lane::Seen<u8> {
    lane::Seen { mind: id, urgency: Urgency::Want, waited: Duration::ZERO, deadline: Some(Duration::from_secs(1)), phase: Phase::Decode, held: Duration::ZERO }
}

/// A decoding mind that has waited `waited_ms`, 60 MB deep and warm.
fn mind(id: u8, waited_ms: u64) -> Mind<u8> {
    Mind {
        mind: id,
        urgency: Urgency::Want,
        waited: Duration::from_millis(waited_ms),
        deadline: Some(Duration::from_secs(1)),
        phase: Phase::Decode,
        kv_bytes: Measured::Value(60 << 20),
        cold_bytes: Measured::Value(0),
        remaining: initial(1),
        step: hers(Duration::from_millis(26)),
        switch_in: hers(Duration::from_micros(10)),
        on_core: initial(Duration::ZERO),
        overhead: initial(Duration::ZERO),
        depth: initial(0.0),
        prefix_hit: Measured::Unmeasured,
        unserved: Measured::Unmeasured,
        switch_unpriced: false,
    }
}

fn envelope<U: UseCase>(situation: &U::Situation) -> (Gate<U::Action>, Vec<U::Action>) {
    let mut admissible = Vec::new();
    let gate = U::envelope(situation, &mut admissible);
    (gate, admissible)
}

// what this catches: the lane's envelope letting a policy starve a mind past her deadline, offering a
// switch to nobody, or a batch wider than the Core can step; and a decision that allocates per step
// (actions are slots and masks, so the record ring and the buffer are reused).
#[test]
fn the_lane_forces_an_overdue_mind_and_offers_batches_only_as_wide_as_the_core() {
    let overdue = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 400), mind(3, 1_200)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&overdue).0, Gate::Forced(lane::Action::Switch(1)));

    let open = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 10), mind(3, 20)], batch_width: 2, background_owed: false };
    let (gate, offered) = envelope::<Lane<u8>>(&open);
    assert_eq!(gate, Gate::Choose);
    // the batch (the running mind and slot 0, as wide as the Core) replaces continuing her and switching to slot 0;
    // a switch to slot 1, which the batch cannot hold, stays offered
    assert_eq!(offered, vec![lane::Action::Switch(1), lane::Action::Batch(0b1)]);

    let alone = lane::Situation::<u8> { running: None, ready: vec![], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&alone).0, Gate::Forced(lane::Action::Idle));

    // the record ring, on one stream (where continuing is offered): what it keeps is the point, not the batch
    let steady = lane::Situation { batch_width: 1, ..open.clone() };
    let mut decider: Decider<Lane<u8>> = Decider::new(Box::new(Baseline), capacity(4));
    let step = lane::Outcome { tokens: Measured::Value(1), engine: Duration::from_millis(26), waited: lane::Waited::Bounded { wait: Duration::from_millis(20), bound: Duration::from_secs(1) }, switching: Duration::ZERO, served: Measured::Unmeasured };
    for _ in 0..16 {
        let Decided::Act(id, lane::Action::Continue) = decider.decide(&steady, &read(1)) else { panic!("test: the baseline continues") };
        assert!(decider.outcome(id, step).is_some(), "each step's outcome closes its record");
    }
    assert_eq!(decider.records().count(), 4, "the ring keeps what it declared");
}

// what this catches (Codex on #6278): observed capacity treated as a plan; a lease that ends before the
// work does, whose price passes the budget, or whose guaranteed rate cannot finish the work in its term
// (a zero rate; 1 unit/s for 100 units), admitting the work; unmeasured work admitted to a peer.
#[test]
fn placement_admits_a_peer_only_under_a_lease_that_carries_the_work_within_budget() {
    let now = Instant::now();
    let measured = |seconds| Measured::Value(Duration::from_secs(seconds));
    let lease = |rate, until_s, per_unit| Capacity::Committed(Lease { amount: Rate(rate), until: now + Duration::from_secs(until_s), price: Price { per_unit } });
    let peer = |id, capacity| placement::Holder { id, capacity, transfer: measured(2), queue: measured(1) };
    let holders = vec![
        peer(1, Capacity::Observed { rate: Measured::Value(40.0), as_of: now }),
        peer(2, lease(30.0, 60, 0.05)),
        peer(3, lease(30.0, 7, 0.05)),
        peer(4, lease(30.0, 60, 5.0)),
        peer(5, lease(0.0, 60, 0.05)),
        peer(6, lease(1.0, 60, 0.05)),
    ];
    let work = placement::Work { units: 100.0, predicted: measured(5), budget: 10.0 };
    let situation = placement::Situation { now, work, moves: 1 << 20, warm_here: false, here: lease(30.0, 600, 0.0), holders: holders.clone() };
    let (_, offered) = envelope::<placement::Placement>(&situation);
    assert_eq!(offered, vec![placement::Action::Here, placement::Action::On(1)], "only the lease whose rate finishes the work in its term within budget");
    let unknown = placement::Situation { work: placement::Work { predicted: Measured::Unmeasured, ..work }, holders, ..situation };
    assert_eq!(envelope::<placement::Placement>(&unknown).1, vec![placement::Action::Here], "an unmeasured run cannot be shown to fit");
}

// what this catches: hot work placed on a volume measured slower than one with room (the 5090's SATA
// disk holding a worktree, 2026-11-25), an unmeasured volume refused outright, and (Codex on #6278) a
// full volume chosen when none has room instead of deferring.
#[test]
fn a_hot_working_set_never_lands_on_a_slower_volume_and_no_room_defers() {
    let disk = |id, free_gb: u64, rate| volume::Volume { id, free_bytes: free_gb << 30, rate };
    let volumes = vec![disk(0, 347, Measured::Value(3.0e9)), disk(1, 9_000, Measured::Value(2.0e8)), disk(2, 50, Measured::Unmeasured)];
    let hot = volume::Situation { bytes: 30 << 30, hot: true, volumes: volumes.clone() };
    assert_eq!(envelope::<volume::Placement>(&hot).1, vec![volume::Action::On(0), volume::Action::On(2)]);
    let cold = volume::Situation { hot: false, ..hot.clone() };
    assert!(envelope::<volume::Placement>(&cold).1.contains(&volume::Action::On(1)), "an archive may go to the big disk");
    let huge = volume::Situation { bytes: 20_000 << 30, ..hot };
    assert!(matches!(envelope::<volume::Placement>(&huge).0, Gate::Defer(Deferred { condition: "free bytes on the roomiest volume", .. })));
}

// what this catches: an unmeasured value standing in as a number, a fraction clamped into range, and a
// window that keeps more than it declares or sorts on every read.
#[test]
fn unmeasured_stays_explicit_and_views_keep_what_they_declare() {
    let mut mean = Ewma::new(Fraction::positive(0.5).expect("test: a weight in (0, 1]")); // expect: the test's own precondition
    assert_eq!(mean.mean(), Measured::Unmeasured);
    mean.observe(10.0);
    mean.observe(20.0);
    assert_eq!(mean.mean(), Measured::Value(15.0));
    assert_eq!((Fraction::positive(0.0), Fraction::of(1.5), Fraction::of(f64::NAN)), (None, None, None), "refused, never clamped");
    let [low, half, high] = [0.0, 0.5, 1.0].map(|q| Fraction::of(q).expect("test: a quantile in [0, 1]")); // expect: the test's own precondition
    let mut window = Window::new(capacity(3));
    assert_eq!(window.quantile(half), Measured::Unmeasured);
    for sample in [5.0, 1.0, 9.0, 7.0] {
        window.observe(sample);
    }
    assert_eq!((window.retains(), window.quantile(low), window.quantile(half), window.quantile(high)), (3, Measured::Value(1.0), Measured::Value(7.0), Measured::Value(9.0)));
}

// what this catches: an addressed mind left behind a running one that only wants to continue, and a
// needless switch at equal need (the switch is cheap, but a policy that thrashes is not need-first).
#[test]
fn need_first_switches_to_a_more_urgent_mind_and_otherwise_continues() {
    let urgent = |id, waited| lane::Mind { urgency: Urgency::Urgent, ..mind(id, waited) };
    let mut policy = lane::NeedFirst;
    let mut decide = |situation: &lane::Situation<u8>| {
        let (gate, admissible) = envelope::<Lane<u8>>(situation);
        assert_eq!(gate, Gate::Choose, "nobody is overdue");
        admissible[Policy::<Lane<u8>>::choose(&mut policy, situation, &admissible).index]
    };
    let addressed = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 300), urgent(3, 10)], batch_width: 1, background_owed: false };
    assert_eq!(decide(&addressed), lane::Action::Switch(1), "the addressed mind takes the next step");
    let equal = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 300)], batch_width: 1, background_owed: false };
    assert_eq!(decide(&equal), lane::Action::Continue, "at equal need the running mind continues until a bound forces otherwise");
    let idle = lane::Situation { running: None, ready: vec![mind(2, 100), urgent(3, 10), mind(4, 900)], batch_width: 1, background_owed: false };
    assert_eq!(decide(&idle), lane::Action::Switch(1), "with nobody running, the most urgent starts");
}

// what this catches: an algorithm wired in as a type instead of created by name (OpenCV's
// Algorithm::create), a name meaning two algorithms, an unknown name built anyway, a parameter set
// outside its range or under a wrong name, and a saved state that does not restore what was learned.
#[test]
fn lane_algorithms_are_created_by_name_with_typed_params_and_saved_state() {
    let registry = lane::algorithms::<u8>().expect("test: distinct names register"); // expect: the test's own precondition
    assert_eq!(registry.names().collect::<Vec<_>>(), vec!["baseline", "need-first", "cost-model", "linear-ucb"]);
    assert!(matches!(registry.create("no-such-algorithm"), Err(Unknown { use_case: "lane", name: "no-such-algorithm" })));
    assert!(lane::algorithms::<u8>().and_then(|r| r.register("cost-model", || Box::new(Baseline))).is_err(), "a name means one algorithm");

    let mut cost = registry.create("cost-model").expect("test: registered"); // expect: the test's own precondition
    assert_eq!(cost.params(), &["margin"]);
    assert_eq!(cost.param("margin"), None, "nothing set, saved or measured: no margin yet, never a constant");
    assert!(matches!(cost.set_param("margin", Param::Real(1.5)), Err(Refused::Value { .. })), "refused out of range, never clamped");
    assert!(matches!(cost.set_param("depth", Param::Real(0.1)), Err(Refused::Unknown("depth"))));
    cost.set_param("margin", Param::Real(0.25)).expect("test: in range"); // expect: the test's own precondition
    let mut saved = Vec::new();
    cost.save(&mut saved);
    let mut restored = registry.create("cost-model").expect("test: registered"); // expect: the test's own precondition
    restored.load(&saved).expect("test: its own state loads"); // expect: the test's own precondition
    assert_eq!(restored.param("margin"), Some(Param::Real(0.25)), "a restart resumes what it was set to");
    assert!(saved.split_last().is_some_and(|(_, truncated)| restored.load(truncated).is_err()), "a truncated state is refused");
}

// what this catches: a mind's wait counted in decisions or seconds instead of the engine's own steps, so the lane and
// the pager would age her on different clocks. Three steps by others after hers: she is three frames unserved; a mind
// who never stepped in this incarnation is unmeasured, never zero.
#[test]
fn a_mind_is_unserved_by_the_frames_stepped_since_her_last() {
    use super::cases::lane::{Phase, Seen};
    use super::cases::lane_history::{LaneHistory, Observation, Views};
    let step = |mind: u8| Observation::Stepped { mind, took: Duration::from_millis(10), tokens: 1, at: 0, prefill: false, switched: false };
    let seen = |mind: u8| Seen { mind, urgency: Urgency::Want, waited: Duration::ZERO, deadline: None, phase: Phase::Decode, held: Duration::ZERO };
    let mut history = LaneHistory::new(Views::default());
    history.observe(step(1));
    for _ in 0..3 {
        history.observe(step(2));
    }
    assert_eq!(history.frame(), 4);
    assert_eq!(history.mind(seen(1), Fraction::HALF).unserved, Measured::Value(3));
    assert_eq!(history.mind(seen(2), Fraction::HALF).unserved, Measured::Value(0));
    assert_eq!(history.mind(seen(3), Fraction::HALF).unserved, Measured::Unmeasured);
}

// what this catches: features left unmeasured when the executor reported them, a track kept after its
// mind left, a step time not per
// token, a remainder that ignores what she already decoded (or reads a mind past her median as done), and an unseen
// mind given invented numbers.
// what this catches: a switch priced from an average when what it copies grows (the 5090, 2026-12-02: 2,584 switches
// in 900 s at ~105 ms, every mind priced alike). A Core whose switched step costs 2 ms plus 50 ms a GiB copied prices
// a mind who holds 1 GiB near that line, and higher than one who holds 256 MiB.
#[test]
fn a_switch_is_priced_at_the_bytes_it_would_copy() {
    use super::cases::lane_history::{LaneHistory, Observation, Views};
    const MIB: u64 = 1 << 20;
    let line = |bytes: u64| Duration::from_secs_f64(0.002 + 0.050 * bytes as f64 / (1u64 << 30) as f64);
    let mut history = LaneHistory::new(Views::default());
    for mind in [1u8, 2] {
        history.observe(Observation::Stepped { mind, took: Duration::from_millis(10), tokens: 1, at: 0, prefill: false, switched: false });
    }
    let leaving = 64 * MIB;
    for i in 0..1_024u64 { // a busy node switches thousands of times an hour: the ridge prior (one zero a feature) is outweighed
        let (coming, going) = if i % 2 == 0 { (1u8, 2u8) } else { (2, 1) };
        let holds = (i % 4 + 1) * 256 * MIB;
        history.observe(Observation::Moved { mind: going, out: true, kv: leaving, rs: 0 });
        history.observe(Observation::Moved { mind: coming, out: false, kv: holds, rs: 0 });
        history.observe(Observation::SwitchedIn { mind: coming, took: Duration::from_micros(10) });
        // a real switch's cost jitters (a noiseless line would read every tiny residual as a change in the world)
        let jitter = if i % 3 == 0 { Duration::from_micros(300) } else { Duration::ZERO };
        history.observe(Observation::Stepped { mind: coming, took: Duration::from_millis(10) + line(holds + leaving) + jitter, tokens: 1, at: 1, prefill: false, switched: true });
    }
    let median = Fraction::of(0.5).expect("test: a quantile"); // expect: the test's own precondition
    let priced = |history: &mut LaneHistory<u8>, id: u8, holds: u64| {
        history.observe(Observation::Moved { mind: id, out: false, kv: holds, rs: 0 });
        let her = history.mind(seen(id), median).switch_in;
        assert_eq!(her.basis(), Basis::Hers, "priced at her own bytes");
        her.value()
    };
    let big = priced(&mut history, 1, 1024 * MIB);
    let small = priced(&mut history, 2, 256 * MIB);
    let want = Duration::from_micros(10) + line(1024 * MIB + leaving);
    assert!(big > small, "a mind holding more is priced higher: {big:?} vs {small:?}");
    assert!(big.abs_diff(want) < Duration::from_millis(1), "within its jitter of the Core's line: {big:?} vs {want:?}");
    // what this catches (Joel 12-09: "never guesses except ... resumes from state of something measured before"): a
    // mind whose bytes this Core has not measured priced as a free switch while the Core had measured a thousand. She
    // comes in as a typical mind does here, at the bytes a move out copies, read from the Core's own line; so does a
    // mind with no track at all (every mind after a restart: tracks are not saved).
    let untracked = history.mind(seen(9), median).switch_in;
    history.observe(Observation::Stepped { mind: 3, took: Duration::from_millis(10), tokens: 1, at: 0, prefill: false, switched: false });
    for unseen in [untracked, history.mind(seen(3), median).switch_in] {
        assert_eq!(unseen.basis(), Basis::Core, "priced from this Core's switches");
        assert!(unseen.value().abs_diff(line(2 * leaving)) < Duration::from_millis(1), "at the Core's line for a typical move: {unseen:?}");
    }
    // what this catches: a node that relearns its switch cost at every restart (Joel, 2026-12-03: "it has to work and
    // learn dynamically on every machine"). Saved and loaded, a fresh history prices her switch exactly as before.
    let mut saved = Vec::new();
    history.save(&mut saved);
    let mut resumed = LaneHistory::new(Views::default());
    resumed.load(&saved).expect("test: its own saved state loads"); // expect: the test's own assertion
    resumed.observe(Observation::SwitchedIn { mind: 1, took: Duration::from_micros(10) });
    assert_eq!(priced(&mut resumed, 1, 1024 * MIB), big, "a resumed Core prices a switch as the one that saved it");
    assert!(resumed.load(&saved[..saved.len() - 1]).is_err(), "a truncated state is refused whole");
}

#[test]
fn the_lane_history_fills_what_the_executor_observed_and_nothing_else() {
    use super::cases::lane_history::{LaneHistory, Observation, Views};
    let views = Views { smoothing: Fraction::positive(1.0).expect("test: a weight"), turns: capacity(4), ..Views::default() }; // expect: the test's own precondition
    let mut history = LaneHistory::new(views);
    for decoded in [100, 300, 200] {
        history.observe(Observation::TurnEnded { mind: 1u8, decoded });
    }
    history.observe(Observation::Stepped { mind: 1, took: Duration::from_millis(260), tokens: 10, at: 0, prefill: false, switched: false });
    history.observe(Observation::Stepped { mind: 1, took: Duration::from_micros(31_600), tokens: 1, at: 10, prefill: false, switched: true });
    history.observe(Observation::SwitchedIn { mind: 1, took: Duration::from_micros(10) });
    history.observe(Observation::Reused { mind: 1, reused: 900, prompt: 1_000 });
    history.observe(Observation::Resident { mind: 1, kv_bytes: 64 << 20, cold_bytes: Measured::Value(0) });
    let median = Fraction::of(0.5).expect("test: a quantile"); // expect: the test's own precondition
    let her = history.mind(seen(1), median);
    assert_eq!(her.step, hers(Duration::from_micros(31_600)), "per token, over every step she took (a weight of one: the latest), the switched one too");
    assert_eq!(her.switch_in, hers(Duration::from_micros(5_610)), "her bind and the 5.6 ms her switched step took beyond her plain one");
    assert_eq!((her.prefix_hit, her.kv_bytes), (Measured::Value(0.9), Measured::Value(64 << 20)));
    assert_eq!(her.remaining, hers(189), "the median turn (200) less the 11 she decoded");
    let stranger = history.mind(seen(7), median);
    assert_eq!((stranger.step, stranger.remaining), (Known::new(Duration::from_micros(31_600), Basis::Core), Known::new(200, Basis::Core)), "an unseen mind (a one-off) steps at this Core's rate and is predicted at its typical turn, so her remainder is counted");
    history.observe(Observation::Left { mind: 1 });
    let gone = history.mind(seen(1), median);
    assert_eq!((gone.switch_in.basis(), gone.kv_bytes), (Basis::Initial, Measured::Unmeasured), "a mind that left keeps no track, and this Core has fitted no switch to price her by");
    // past her median turn she is predicted from her longer turns, and past every turn as long again as she has gone:
    // never `0 left`, which dropped three ready dreams out of the background backlog (the M5, 2026-12-02 11:48Z)
    for decoded in [100, 300, 200] {
        history.observe(Observation::TurnEnded { mind: 2u8, decoded });
    }
    history.observe(Observation::Stepped { mind: 2, took: Duration::from_millis(250), tokens: 250, at: 0, prefill: false, switched: false });
    assert_eq!(history.mind(seen(2), median).remaining, hers(50), "her one longer turn (300) less the 250 she decoded");
    history.observe(Observation::Stepped { mind: 2, took: Duration::from_millis(100), tokens: 100, at: 250, prefill: false, switched: false });
    assert_eq!(history.mind(seen(2), median).remaining, hers(350), "past every turn she has had: as long again as the 350 she decoded");
    // her tenure is what the engine that binds her says she was served (one owner, `PersonaEngine::holding`), in whole
    // milliseconds; the history keeps no holder of its own to disagree with it
    let held = lane::Seen { held: Duration::from_micros(60_400), ..seen(3) };
    assert_eq!((history.mind(held, median).on_core, history.mind(seen(4), median).on_core), (hers(Duration::from_millis(60)), hers(Duration::ZERO)), "hers as the engine served her; none for a mind not holding the Core");
}

// what this catches: a cost model that switches on a fixed count instead of costs: a running mind whose
// next step fits every waiter's slack continues; a waiter whose slack is nearly spent is brought in; and
// a costly switch (a deep cold mind) leaves less slack, so she is brought in sooner, before her bound.
#[test]
fn the_cost_model_continues_while_steps_fit_and_brings_in_the_tightest_waiter() {
    let registry = lane::algorithms::<u8>().expect("test: distinct names register"); // expect: the test's own precondition
    let mut cost = registry.create("cost-model").expect("test: registered"); // expect: the test's own precondition
    cost.set_param("margin", Param::Real(0.5)).expect("test: the margin this scenario is written at"); // expect: the test's own precondition
    let mut decide = |situation: &lane::Situation<u8>| {
        let (gate, admissible) = envelope::<Lane<u8>>(situation);
        match gate {
            Gate::Choose => admissible[cost.choose(situation, &admissible).index],
            Gate::Forced(action) => action, // the envelope decided before the policy was asked
            Gate::Defer(why) => panic!("test: the lane never defers, deferred on {why:?}"),
        }
    };
    let running = mind(1, 0); // 26 ms a step
    let fresh = lane::Situation { running: Some(running), ready: vec![mind(2, 100)], batch_width: 1, background_owed: false };
    assert_eq!(decide(&fresh), lane::Action::Continue, "900 ms of slack: her next 26 ms step fits");
    let near = lane::Situation { running: Some(running), ready: vec![mind(2, 100), mind(3, 960)], batch_width: 1, background_owed: false };
    assert_eq!(decide(&near), lane::Action::Switch(1), "40 ms of slack, half kept: the tightest is brought in");
    let cold = lane::Mind { switch_in: hers(Duration::from_millis(880)), ..mind(4, 100) };
    let costly = lane::Situation { running: Some(running), ready: vec![mind(2, 100), cold], batch_width: 1, background_owed: false };
    assert_eq!(decide(&costly), lane::Action::Switch(1), "her 880 ms switch leaves 20 ms of slack: she is brought in now (the envelope, before the policy is asked)");
}

// what this catches: a forced switch whose price is most of the bound, paid at every step: the 5090 on 78c8cdc26a,
// 2026-12-08 00:17-00:32Z, 1000 of 1000 decisions a forced one-token `Switch` (switch-ins 241 and 820 ms, 1 s bound),
// 845 s of 900 switching. The running mind keeps the Core until she has been served as long as the switch costs
// (rent or buy), a cheap switch (unified memory) still comes at once, and a dream never holds a tenure against an act.
#[test]
fn a_switch_is_paid_for_only_once_the_running_mind_was_served_as_long() {
    let on_core = |ms| hers(Duration::from_millis(ms));
    let kimi = |held| lane::Mind { switch_in: hers(Duration::from_millis(241)), on_core: on_core(held), ..mind(1, 0) };
    let sahar = lane::Mind { switch_in: hers(Duration::from_millis(820)), on_core: on_core(0), ..mind(2, 280) };
    let at = |running| lane::Situation { running: Some(running), ready: vec![sahar], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&at(kimi(100))).0, Gate::Forced(lane::Action::Continue), "100 ms served against an 820 ms switch: the switch would buy only transitions");
    assert_eq!(envelope::<Lane<u8>>(&at(kimi(830))).0, Gate::Forced(lane::Action::Switch(0)), "served longer than the switch costs: she is brought in");
    let cheap = lane::Mind { switch_in: hers(Duration::from_micros(10)), ..sahar };
    let unified = lane::Situation { running: Some(kimi(26)), ready: vec![lane::Mind { waited: Duration::from_millis(990), ..cheap }], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&unified).0, Gate::Forced(lane::Action::Switch(0)), "a pointer switch is paid for by one step: the bound decides as before");
    let dream = lane::Mind { urgency: Urgency::Content, deadline: Urgency::Content.wait_bound(), ..kimi(100) };
    assert!(matches!(envelope::<Lane<u8>>(&at(dream)).0, Gate::Forced(lane::Action::Switch(0) | lane::Action::Batch(_))), "a dream yields to an act whatever she cost");
    let unseen = lane::Mind { on_core: initial(Duration::ZERO), ..kimi(0) };
    assert_eq!(envelope::<Lane<u8>>(&at(unseen)).0, Gate::Forced(lane::Action::Switch(0)), "no switch-in seen yet: nothing to weigh, the bound decides");
    // what this catches (the M5 on 27e7375b71, 2026-12-10 14:44:45Z): a hold that restarts at every bind never pays for
    // a mind priced in seconds, so two residents trading the Core starved her; her own wait pays for her switch
    let cold = lane::Mind { switch_in: hers(Duration::from_secs(14)), on_core: on_core(0), ..mind(2, 13_000) };
    let trading = |waited| lane::Situation { running: Some(kimi(40)), ready: vec![lane::Mind { waited: Duration::from_millis(waited), ..cold }], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&trading(13_000)).0, Gate::Forced(lane::Action::Continue), "13 s of service against a 14 s switch: not yet");
    assert_eq!(envelope::<Lane<u8>>(&trading(14_000)).0, Gate::Forced(lane::Action::Switch(0)), "the Core served as long as her switch costs while she waited: she comes in, however short the running mind's own hold");
    // never offered a switch the running mind's service has not yet paid for, only a forced one was held to it
    let calm = |running| lane::Situation { running: Some(running), ready: vec![lane::Mind { waited: Duration::ZERO, ..sahar }], batch_width: 1, background_owed: false };
    let (gate, offered) = envelope::<Lane<u8>>(&calm(kimi(100)));
    assert_eq!((gate, offered), (Gate::Choose, vec![lane::Action::Continue]), "unpaid: the policy may only continue her");
    let (gate, offered) = envelope::<Lane<u8>>(&calm(kimi(830)));
    assert_eq!((gate, offered), (Gate::Choose, vec![lane::Action::Continue, lane::Action::Switch(0)]), "paid: the switch is the policy's to weigh");
}

// A copy on the 5090 used most of the next wait before the first plain step.
// Replay d7fadec4ae424755, decisions 929 and 930, times rounded to microseconds.
#[test]
fn an_incoming_copy_cannot_pay_for_a_forced_return_before_the_bound() {
    for (served, price, waited) in [(61_000, 474_963, 519_358), (34_000, 469_160, 510_780)] {
        let running = lane::Mind { on_core: hers(Duration::from_micros(served)), step: hers(Duration::from_millis(31)), ..mind(1, 0) };
        let waiter = lane::Mind { switch_in: hers(Duration::from_micros(price)), waited: Duration::from_micros(waited), ..mind(2, 0) };
        let at = |peer| lane::Situation { running: Some(running), ready: vec![peer], batch_width: 1, background_owed: false };
        assert_eq!(envelope::<Lane<u8>>(&at(waiter)).0, Gate::Forced(lane::Action::Continue));
        let due = lane::Mind { waited: Duration::from_secs(1), ..waiter };
        assert_eq!(envelope::<Lane<u8>>(&at(due)).0, Gate::Forced(lane::Action::Switch(0)));
        let urgent = lane::Mind { urgency: Urgency::Urgent, ..waiter };
        assert_eq!(envelope::<Lane<u8>>(&at(urgent)).0, Gate::Forced(lane::Action::Switch(0)));
    }
}

// 5090, 2026-12-15 11:23Z. Returning to an urgent decoder after one token
// paid ~456 ms for 36 ms of service on every one of 314 observed switches.
#[test]
fn mixed_priority_decode_uses_only_slack_left_after_the_return_copy() {
    let running = Mind { step: hers(Duration::from_millis(36)), on_core: hers(Duration::from_millis(36)), ..mind(1, 0) };
    let urgent = Mind { urgency: Urgency::Urgent, switch_in: hers(Duration::from_millis(465)), unserved: Measured::Value(1), ..mind(2, 492) };
    let at = |peer| lane::Situation { running: Some(running), ready: vec![peer], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&at(urgent)).0, Gate::Forced(lane::Action::Continue));
    let mut with_background = at(urgent);
    with_background.ready.push(Mind { deadline: None, urgency: Urgency::Content, ..mind(3, 0) });
    assert_eq!(envelope::<Lane<u8>>(&with_background).0, Gate::Forced(lane::Action::Continue));
    let arrived = Mind { waited: Duration::from_millis(4), ..urgent };
    assert_ne!(envelope::<Lane<u8>>(&at(arrived)).0, Gate::Forced(lane::Action::Continue));
    let tight = Mind { waited: Duration::from_millis(528), ..urgent };
    assert_eq!(envelope::<Lane<u8>>(&at(tight)).0, Gate::Forced(lane::Action::Switch(0)));
    let fresh = Mind { phase: Phase::Prefill { remaining: 1, at: 0 }, ..urgent };
    assert_ne!(envelope::<Lane<u8>>(&at(fresh)).0, Gate::Forced(lane::Action::Continue));
    let pointer = Mind { switch_in: hers(Duration::from_micros(51)), ..urgent };
    assert_ne!(envelope::<Lane<u8>>(&at(pointer)).0, Gate::Forced(lane::Action::Continue));
}

// what this catches: a Core whose minds are always switched in never measures a plain step, so it never learns a
// switch's rebuild and prices every switch at its pointer bind: the M5, 2026-12-12, binds p50 51 us, about one switch
// a token, 29,967 graphs encoded for another mind in one 2,364-token turn. An unpriced running mind keeps the Core one
// more step, even against a waiter at her bound; once priced the bound decides as before; a more urgent mind (a live
// call) and a dream's yield are untouched.
#[test]
fn an_unpriced_mind_keeps_the_core_one_step_so_her_switch_can_be_priced() {
    let overdue = lane::Mind { waited: Duration::from_millis(990), ..mind(2, 0) };
    let at = |running| lane::Situation { running: Some(running), ready: vec![overdue], batch_width: 1, background_owed: false };
    let unpriced = lane::Mind { switch_unpriced: true, ..mind(1, 0) };
    assert_eq!(envelope::<Lane<u8>>(&at(unpriced)).0, Gate::Forced(lane::Action::Continue), "one plain step of hers prices every switch after it");
    assert_eq!(envelope::<Lane<u8>>(&at(mind(1, 0))).0, Gate::Forced(lane::Action::Switch(0)), "priced: the bound decides as before");
    let call = lane::Mind { urgency: Urgency::Urgent, ..overdue };
    let urgent = lane::Situation { running: Some(unpriced), ready: vec![call], batch_width: 1, background_owed: false };
    let (gate, offered) = envelope::<Lane<u8>>(&urgent);
    assert!(matches!(gate, Gate::Forced(lane::Action::Switch(0)) | Gate::Choose), "a more urgent mind is not held behind the test: {gate:?} {offered:?}");
    if let (Gate::Choose, offered) = envelope::<Lane<u8>>(&urgent) {
        assert!(offered.contains(&lane::Action::Switch(0)), "the urgent mind is offered: {offered:?}");
    }
    let dream = lane::Mind { urgency: Urgency::Content, deadline: Urgency::Content.wait_bound(), ..unpriced };
    assert!(matches!(envelope::<Lane<u8>>(&at(dream)).0, Gate::Forced(lane::Action::Switch(0) | lane::Action::Batch(_))), "a dream yields to an act, priced or not");
}

// what this catches: a margin fixed at its starting value (a constant dressed as an algorithm), a loop
// that only ever moves one way, a step that never adapts, a reading taken when no one waited, and a
// learned state lost across a restart.
#[test]
fn the_cost_models_margin_is_a_control_loop_both_ways_and_survives_a_restart() {
    let registry = lane::algorithms::<u8>().expect("test: distinct names register"); // expect: the test's own precondition
    let mut policy = registry.create("cost-model").expect("test: registered"); // expect: the test's own precondition
    policy.set_param("margin", Param::Real(0.9)).expect("test: a seeded margin"); // expect: the test's own precondition
    let mut decider = Decider::new(policy, capacity(16));
    let margin = |decider: &Decider<Lane<u8>>| match decider.param("margin") {
        Some(Param::Real(margin)) => margin,
        other => panic!("test: a seeded margin, found {other:?}"),
    };
    let contended = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 100)], batch_width: 1, background_owed: false };
    let read = |decider: &mut Decider<Lane<u8>>, situation: &lane::Situation<u8>, waited_ms: u64| {
        let Decided::Act(id, _) = decider.decide(situation, &[]) else { panic!("test: the lane acts") };
        let outcome = lane::Outcome { tokens: Measured::Unmeasured, engine: Duration::from_millis(26), waited: lane::Waited::Bounded { wait: Duration::from_millis(waited_ms), bound: Duration::from_secs(1) }, switching: Duration::ZERO, served: Measured::Unmeasured };
        decider.outcome(id, outcome);
    };
    let start = margin(&decider);
    read(&mut decider, &contended, 1_200);
    let once = margin(&decider);
    assert!(once < start, "a wait past her bound: the margin falls ({start} -> {once})");
    read(&mut decider, &contended, 1_200);
    let twice = margin(&decider);
    assert!(twice / once < once / start, "agreeing readings grow the step: it falls faster");
    read(&mut decider, &contended, 200);
    let calm = margin(&decider);
    assert!(calm > twice, "every waiter inside her bound: the margin rises ({twice} -> {calm})");
    let breached = calm;
    let alone = lane::Situation { running: Some(mind(1, 0)), ready: vec![], batch_width: 1, background_owed: false };
    read(&mut decider, &alone, 0);
    assert_eq!(margin(&decider), breached, "no one waiting is no reading");

    let mut saved = Vec::new();
    decider.save(&mut saved);
    let mut restarted = Decider::new(registry.create("cost-model").expect("test: registered"), capacity(16)); // expect: the test's own precondition
    restarted.load(&saved).expect("test: its own state loads"); // expect: the test's own precondition
    assert_eq!(margin(&restarted), breached, "a restart resumes the learned margin");
    let mut fresh = Decider::new(registry.create("cost-model").expect("test: registered"), capacity(16)); // expect: the test's own precondition
    fresh.load(&[]).expect("test: nothing saved loads as the start"); // expect: the test's own precondition
    assert_eq!(fresh.param("margin"), None, "nothing saved: unseeded, never a constant");
}

// what this catches: a margin that starts from a constant instead of the node's own measurements: the
// first contended decision seeds it from the waiter's slack and the running mind's measured step
// (one step of headroom), and a running mind with no measured step cannot seed, so the waiter is
// brought in.
#[test]
fn the_cost_models_margin_is_seeded_from_the_first_measurements_it_needs() {
    let registry = lane::algorithms::<u8>().expect("test: distinct names register"); // expect: the test's own precondition
    let mut cost = registry.create("cost-model").expect("test: registered"); // expect: the test's own precondition
    let unmeasured = lane::Situation { running: Some(lane::Mind { step: initial(Duration::ZERO), ..mind(1, 0) }), ready: vec![mind(2, 100)], batch_width: 1, background_owed: false };
    let (_, admissible) = envelope::<Lane<u8>>(&unmeasured);
    assert_eq!(admissible[cost.choose(&unmeasured, &admissible).index], lane::Action::Switch(0), "no measured step: nothing to seed from, the waiter comes in");
    assert_eq!(cost.param("margin"), None);
    let measured = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 100)], batch_width: 1, background_owed: false };
    let (_, admissible) = envelope::<Lane<u8>>(&measured);
    assert_eq!(admissible[cost.choose(&measured, &admissible).index], lane::Action::Continue, "seeded: her 26 ms step fits");
    let waiter = mind(2, 100);
    let slack = waiter.slack().bounded().expect("test: the helper's mind has a bound"); // expect: the test's own precondition
    let expected = (slack - Duration::from_millis(26)).as_secs_f64() / slack.as_secs_f64();
    assert_eq!(cost.param("margin"), Some(Param::Real(expected)), "one measured step of headroom in the waiter's slack");
}

/// A Core serving four minds, simulated: each turn prefills its prompt in chunks (0.2 ms a token),
/// sized by the lane (at most 256 tokens), then decodes one token a step (26 ms), then her tool call runs off the Core for two seconds before
/// her next turn. Bringing a mind in costs 5 ms. Turn sizes come from a fixed generator, so every
/// algorithm faces the same work. Answers tokens per second of Core time, the worst wait against the
/// bound, the median turn latency in ms, and turns finished.
fn simulate(policy: Box<dyn Policy<Lane<u8>>>, seconds: u64) -> (f64, f64, Option<u128>, usize, Decider<Lane<u8>>) {
    const CHUNK: u64 = 256;
    const CHUNK_MOST: std::num::NonZeroU64 = std::num::NonZeroU64::MIN.saturating_add(CHUNK - 1);
    let prefill_token = Duration::from_micros(200);
    // what every prefill chunk pays whatever its tokens (the 35B: ~6 ms submit plus a pass over her context)
    let chunk_fixed = Duration::from_millis(12);
    let decode = Duration::from_millis(26);
    let switch = Duration::from_millis(5);
    let think = Duration::from_secs(2);
    let mut seed: u64 = 0x5eed;
    let mut next = |below: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % below
    };
    // (ready since, prompt left, decode left, turn began) or thinking until
    #[derive(Clone, Copy)]
    enum State { Ready { since: Duration, prompt: u64, decode: u64, began: Duration }, Thinking(Duration) }
    let mut minds: Vec<State> = (0..4).map(|_| State::Thinking(Duration::ZERO)).collect();
    let mut decider = Decider::new(policy, capacity(1 << 16));
    let (mut now, mut busy, mut tokens, mut worst) = (Duration::ZERO, Duration::ZERO, 0u64, 0.0f64);
    let mut latencies = Vec::new();
    let mut running: Option<usize> = None;
    let bound = Duration::from_secs(1);
    let as_mind = |id: usize, state: &State, now: Duration| match *state {
        State::Ready { since, prompt, decode: left, .. } => Some(Mind {
            mind: id as u8,
            urgency: Urgency::Want,
            waited: now.saturating_sub(since),
            deadline: Some(bound),
            phase: if prompt > 0 { Phase::Prefill { remaining: prompt, at: 0 } } else { Phase::Decode },
            kv_bytes: Measured::Unmeasured,
            cold_bytes: Measured::Unmeasured,
            remaining: hers(if prompt > 0 { prompt } else { left }),
            step: hers(if prompt > 0 { prefill_token } else { decode }),
            switch_in: hers(switch),
            on_core: initial(Duration::ZERO),
            overhead: if prompt > 0 { hers(chunk_fixed) } else { initial(Duration::ZERO) },
            depth: initial(0.0),
            prefix_hit: Measured::Unmeasured,
            unserved: Measured::Unmeasured,
            switch_unpriced: false, // the simulated switch cost is given, never learned
        }),
        State::Thinking(_) => None,
    };
    while now < Duration::from_secs(seconds) {
        for state in minds.iter_mut() {
            if let State::Thinking(until) = *state {
                if until <= now {
                    *state = State::Ready { since: now, prompt: 512 + next(3_584), decode: 50 + next(350), began: now };
                }
            }
        }
        let mut slots = Vec::new();
        let mut situation = lane::Situation { running: None, ready: Vec::new(), batch_width: 1, background_owed: false };
        for (id, state) in minds.iter().enumerate() {
            let Some(mind) = as_mind(id, state, now) else { continue };
            if running == Some(id) { situation.running = Some(Mind { waited: Duration::ZERO, ..mind }) } else { situation.ready.push(mind); slots.push(id) }
        }
        let Decided::Act(id, action) = decider.decide(&situation, &[]) else { panic!("test: the lane acts") };
        let stepped_mind = match action {
            lane::Action::Continue => situation.running,
            lane::Action::Switch(slot) => situation.ready.get(usize::from(slot)).copied(),
            lane::Action::Batch(_) | lane::Action::Idle => None,
        };
        let allowed = stepped_mind.map_or(CHUNK, |mind| lane::step_tokens(&situation, &mind, CHUNK_MOST, super::Margin::None)); // map_or: no one stepped, nothing sized
        let stepped = match action {
            lane::Action::Continue => running,
            lane::Action::Switch(slot) => slots.get(usize::from(slot)).copied(),
            lane::Action::Batch(_) | lane::Action::Idle => None,
        };
        let Some(who) = stepped else {
            let wake = minds.iter().filter_map(|state| if let State::Thinking(until) = state { Some(*until) } else { None }).min().unwrap_or(now + decode); // unwrap_or: the simulation's own clock
            decider.outcome(id, lane::Outcome { tokens: Measured::Unmeasured, engine: Duration::ZERO, waited: lane::Waited::Bounded { wait: Duration::ZERO, bound: bound }, switching: Duration::ZERO, served: Measured::Unmeasured });
            now = wake.max(now + Duration::from_micros(1));
            continue;
        };
        let mut engine = Duration::ZERO;
        let mut switching = Duration::ZERO;
        if running != Some(who) {
            if let Some(previous) = running {
                if let State::Ready { since, .. } = &mut minds[previous] { *since = now }
            }
            engine += switch;
            switching = switch;
            running = Some(who);
        }
        let State::Ready { prompt, decode: left, began, .. } = &mut minds[who] else { panic!("test: a stepped mind is ready") };
        let left_before = if *prompt > 0 { *prompt } else { *left };
        let moved = if *prompt > 0 { let chunk = (*prompt).min(allowed); *prompt -= chunk; engine += chunk_fixed + prefill_token * chunk as u32; chunk } else { *left -= 1; engine += decode; 1 };
        let finished = *prompt == 0 && *left == 0;
        let began = *began;
        now += engine;
        busy += engine;
        tokens += moved;
        if finished {
            latencies.push(now - began);
            minds[who] = State::Thinking(now + think);
            running = None;
        }
        let waits = minds.iter().enumerate().filter(|(other, _)| Some(*other) != running).filter_map(|(_, state)| if let State::Ready { since, .. } = state { Some(now - *since) } else { None });
        let longest = waits.max().unwrap_or(Duration::ZERO); // unwrap_or: nobody waiting
        worst = worst.max(longest.as_secs_f64() / bound.as_secs_f64());
        decider.outcome(id, lane::Outcome { tokens: Measured::Value(moved), engine, waited: lane::Waited::Bounded { wait: longest, bound: bound }, switching, served: lane::served(moved, hers(left_before)) });
    }
    latencies.sort();
    let median = latencies.get(latencies.len() / 2).map(Duration::as_millis); // none when no turn finished
    (tokens as f64 / busy.as_secs_f64(), worst, median, latencies.len(), decider)
}

// what this catches: the stock learner failing to learn the lane (its predictions of what an action
// moves do not improve with experience) or trading the wait bound away; and it reports how each lane
// algorithm does on the same simulated Core, the comparison that picks which one serves.
#[test]
fn the_stock_linear_learner_learns_the_lane_and_keeps_the_bound() {
    let registry = lane::algorithms::<u8>().expect("test: distinct names register"); // expect: the test's own precondition
    for name in ["need-first", "cost-model", "linear-ucb"] {
        let (rate, worst, median, turns, _) = simulate(registry.create(name).expect("test: registered"), 300); // expect: the test's own precondition
        println!("{name:>11}: {rate:7.1} tok/s of Core, worst wait {worst:.2} of the bound, turn p50 {median:?} ms, {turns} turns");
    }
    let (_, worst, _, _, decider) = simulate(registry.create("linear-ucb").expect("test: registered"), 300); // expect: the test's own precondition
    assert!(worst <= 1.1, "the envelope keeps every wait near its bound: {worst}");
    // chronological prediction error of the chosen actions' throughput, early against late
    let errors: Vec<f64> = decider.records().filter_map(|record| match (record.verdict, record.outcome) {
        (Verdict::Chosen { expected: Some(expected), .. }, Some(lane::Outcome { engine, served: Measured::Value(served), .. })) if engine > Duration::ZERO => Some((served / engine.as_secs_f64() - expected).abs() / (served / engine.as_secs_f64()).max(f64::MIN_POSITIVE)),
        _ => None,
    }).collect();
    let tenth = errors.len() / 10;
    let mean = |slice: &[f64]| slice.iter().sum::<f64>() / slice.len() as f64;
    let (early, late) = (mean(&errors[..tenth]), mean(&errors[errors.len() - tenth..]));
    println!("linear-ucb prediction error: first tenth {early:.3}, last tenth {late:.3} relative over {} choices", errors.len());
    assert!(late < early, "it learns what its actions move: {early} -> {late}");

    // a restart resumes what it learned: the same choice and expectation in the same situation
    let mut saved = Vec::new();
    decider.save(&mut saved);
    let mut restarted = registry.create("linear-ucb").expect("test: registered"); // expect: the test's own precondition
    restarted.load(&saved).expect("test: its own state loads"); // expect: the test's own precondition
    assert!(restarted.load(&saved[1..]).is_err(), "a truncated state is refused whole");
    let mut learned = registry.create("linear-ucb").expect("test: registered"); // expect: the test's own precondition
    learned.load(&saved).expect("test: its own state loads"); // expect: the test's own precondition
    let contended = lane::Situation { running: Some(mind(1, 0)), ready: vec![mind(2, 400), mind(3, 700)], batch_width: 1, background_owed: false };
    let (_, admissible) = envelope::<Lane<u8>>(&contended);
    let fresh = registry.create("linear-ucb").expect("test: registered").choose(&contended, &admissible); // expect: the test's own precondition
    assert_eq!(restarted.choose(&contended, &admissible), learned.choose(&contended, &admissible));
    assert_ne!(learned.choose(&contended, &admissible).expected, fresh.expected, "what was learned differs from the unlearned start");
}

// what this catches (the M5, 2026-11-25 19:40 to 19:50Z: other minds 7 to 9 s without a step under a
// 1 s bound): a step that cannot be preempted sized to the engine's batch instead of every other
// mind's slack; and (IntelMac, 2026-12-05) an unmeasured Core given the whole batch for its first step.
#[test]
fn a_step_is_no_longer_than_the_tightest_other_minds_slack() {
    let prefilling = Mind { phase: Phase::Prefill { remaining: 30_000, at: 0 }, step: hers(Duration::from_micros(200)), ..mind(1, 0) };
    let waiter = mind(2, 900); // 100 ms of bound left, less her 10 us switch
    let contended = lane::Situation { running: Some(prefilling), ready: vec![waiter], batch_width: 1, background_owed: false };
    assert_eq!(lane::step_tokens(&contended, &prefilling, BATCH, super::Margin::None), 499, "her slack at 0.2 ms a token");
    let alone = lane::Situation { running: Some(prefilling), ready: vec![], batch_width: 1, background_owed: false };
    assert_eq!(lane::step_tokens(&alone, &prefilling, BATCH, super::Margin::None), 4_096, "no one else waits: the whole batch, inside the act bound");
    let overdue = lane::Situation { running: Some(prefilling), ready: vec![mind(2, 1_500)], batch_width: 1, background_owed: false };
    assert_eq!(lane::step_tokens(&overdue, &prefilling, BATCH, super::Margin::None), 1, "no slack left: one token, so she still advances");
    // regression for the M5 on 9d2d4c883f, 2026-12-12 00:58-01:19Z (4,700 copies, 10.3 TB in 21 min): an overdue waiter
    // whose switch is a copy is not served by one-token steps each paying that copy; the step carries the copy's worth
    let copied = lane::Situation { running: Some(prefilling), ready: vec![Mind { switch_in: hers(Duration::from_millis(300)), ..mind(2, 1_500) }], batch_width: 1, background_owed: false };
    let paid = lane::within(&prefilling, Duration::from_millis(300), BATCH, super::Margin::None);
    assert!(paid > 1_000, "300 ms of her prefill at 0.2 ms a token: {paid}");
    assert_eq!(lane::step_tokens(&copied, &prefilling, BATCH, super::Margin::None), paid, "the step before a copy carries that copy's worth of her work");
    let unmeasured = Mind { step: initial(Duration::ZERO), ..prefilling };
    assert_eq!(lane::step_tokens(&contended, &unmeasured, BATCH, super::Margin::None), 1, "the Core's first step moves one token, which measures it");
    // regression for the M5 2026-12-13: every waiter overdue, a deep prefill stepped one token at a time, each step paying
    // its whole ~195 ms fixed part (1,305 steps at 5 tok/s). With her fixed part measured, a step carries its worth.
    let deep = Mind { overhead: hers(Duration::from_millis(195)), step: hers(Duration::from_micros(1_270)), ..prefilling };
    let crowded = lane::Situation { running: Some(deep), ready: vec![mind(2, 1_500)], batch_width: 1, background_owed: false };
    assert_eq!(lane::step_tokens(&crowded, &deep, BATCH, super::Margin::None), 153, "195 ms of fixed part at 1.27 ms a token: 153 tokens");
}

// what this catches (the M5, 2026-11-25 20:54 to 21:04Z: 929 violations at p50 1.02 of the bound,
// twelve resident turns at once): waiters checked one at a time, so a crowd nearing the bound together
// each looked safe and overran by a step apiece. Counting the queue, the most pressed is forced while
// every one of them can still be reached in time.
#[test]
fn a_crowd_nearing_the_bound_is_served_before_anyone_passes_it() {
    let running = mind(1, 0); // 26 ms a step
    // three waiters with 50, 55 and 60 ms of bound left: each alone fits one more step, but the third
    // is reached only after three (78 ms)
    let crowd = lane::Situation { running: Some(running), ready: vec![mind(2, 950), mind(3, 945), mind(4, 940)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&crowd).0, Gate::Forced(lane::Action::Switch(0)), "the most pressed goes now");
    let spread = lane::Situation { running: Some(running), ready: vec![mind(2, 900), mind(3, 600), mind(4, 300)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&spread).0, Gate::Choose, "waiters far apart leave the choice to the policy");
}

// what this catches (the M5, 2026-11-25 21:09 to 21:19Z: dream consolidation at Content took 62% of the
// Core from residents at Want): a policy offered background work beside a mind's act, which a
// finish-the-least-left-first objective serves first. Only the most urgent class is offered; less
// urgent work steps when none of it is ready, or when its bound forces it.
#[test]
fn a_less_urgent_mind_steps_only_when_no_more_urgent_one_is_ready_or_her_bound_forces_her() {
    let dream = |id: u8, waited_ms: u64| Mind { urgency: Urgency::Content, ..mind(id, waited_ms) };
    let resident = mind(2, 100); // Want
    let outranked = lane::Situation { running: Some(dream(1, 0)), ready: vec![dream(3, 100), resident], batch_width: 1, background_owed: false };
    let (gate, offered) = envelope::<Lane<u8>>(&outranked);
    assert_eq!((gate, offered), (Gate::Choose, vec![lane::Action::Switch(1)]), "a running dream yields to her act; another dream is not offered");
    let serving = lane::Situation { running: Some(mind(1, 0)), ready: vec![dream(3, 500)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&serving).0, Gate::Forced(lane::Action::Continue), "her act keeps the Core over a dream");
    let aged = lane::Situation { running: Some(mind(1, 0)), ready: vec![dream(3, 990)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&aged).0, Gate::Forced(lane::Action::Switch(0)), "a dream at her bound still steps: no mind starves");
}

// what this catches (the M5, 2026-11-25 21:24 to 21:34Z: twenty dreams each held to a 1 s bound,
// 2,509 violations): background work held to a per-item wait instead of its class's queue staying in
// check. It steps in slack; when what arrives outruns what it is served, it is owed steps above acts
// that still have room; and acts near their own bound still come first.
#[test]
fn background_work_keeps_its_queue_in_check_instead_of_a_wait_bound() {
    use super::cases::lane_history::{LaneHistory, Views};
    let mut history = LaneHistory::<u8>::new(Views::default());
    assert!(history.background(Duration::from_secs(10), Duration::ZERO), "work arrived and none was served: owed");
    let mut steady = LaneHistory::<u8>::new(Views::default());
    assert!(!steady.background(Duration::ZERO, Duration::ZERO), "nothing waiting: nothing owed");
    let dream = Mind { urgency: Urgency::Content, deadline: Urgency::Content.wait_bound(), ..mind(3, 30_000) };
    let quiet = lane::Situation { running: Some(mind(1, 0)), ready: vec![dream], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&quiet).0, Gate::Forced(lane::Action::Continue), "a dream waits as long as its queue keeps up: no per-item bound");
    // what this catches (the M5 on 5ebf95e665, 08:08-08:14Z: a boot's 13 dreams took 160 s of 201 s decoding and the
    // residents' first turns took 292 s and 393 s): a dream in an act's way. Owed, it rides her decoding step as a
    // batch and never takes her step; running, it yields at once to a ready act; with no act it takes the Core.
    let owed = lane::Situation { background_owed: true, ..quiet.clone() };
    assert_ne!(envelope::<Lane<u8>>(&owed).0, Gate::Forced(lane::Action::Switch(0)), "owed, it never takes her step from her");
    let batched = lane::Situation { batch_width: 2, ..owed.clone() };
    assert_eq!(envelope::<Lane<u8>>(&batched).0, Gate::Forced(lane::Action::Batch(1)), "owed, it rides her decoding step: both advance");
    let alone = lane::Situation { running: None, ready: vec![dream], batch_width: 1, background_owed: true };
    assert_eq!(envelope::<Lane<u8>>(&alone).0, Gate::Forced(lane::Action::Switch(0)), "with no act waiting it takes the Core");
    let dreaming = lane::Situation { running: Some(dream), ready: vec![mind(2, 10)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&dreaming).0, Gate::Forced(lane::Action::Switch(0)), "a running dream yields at once to a ready act");
    let pressed = lane::Situation { ready: vec![dream, mind(2, 990)], background_owed: true, ..quiet };
    assert_eq!(envelope::<Lane<u8>>(&pressed).0, Gate::Forced(lane::Action::Switch(1)), "an act at her bound still comes first");
}

// what this catches (the M5, 2026-11-26: under a crowd, chunks sized by a per-token rate shrank toward
// one token, each paying a full step: Benchy prefilled 3,197 tokens in 57.6 s): a step's fixed part
// ignored. The line recovers a step's fixed part and its part a token; a chunk is sized by what its room
// buys after the fixed part; and the queue is served before the room is too small for a chunk worth its
// fixed part.
#[test]
fn a_prefill_chunk_pays_its_fixed_part_and_is_never_too_small_to_be_worth_it() {
    let mut fit = ChunkFit::new(Fraction::QUARTER);
    for tokens in [256, 1_024, 64, 2_048, 512] {
        fit.observe(Chunk { tokens, at: 0, took: Duration::from_secs_f64(0.012 + 0.0002 * tokens as f64) });
    }
    let Measured::Value(cost) = fit.fit() else { panic!("test: five chunks of different sizes fit") };
    assert!((cost.fixed - 0.012).abs() < 1e-9 && (cost.per_token - 0.0002).abs() < 1e-12 && cost.depth.abs() < 1e-12, "{cost:?}");
    let prefilling = Mind { phase: Phase::Prefill { remaining: 30_000, at: 0 }, step: hers(Duration::from_micros(200)), overhead: hers(Duration::from_millis(12)), ..mind(1, 0) };
    let roomy = lane::Situation { running: Some(prefilling), ready: vec![mind(2, 900)], batch_width: 1, background_owed: false };
    assert_eq!(lane::step_tokens(&roomy, &prefilling, BATCH, super::Margin::None), 439, "(100 ms of room less 12 ms fixed) at 0.2 ms a token");
    let tight = lane::Situation { running: Some(prefilling), ready: vec![mind(2, 980)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&tight).0, Gate::Forced(lane::Action::Switch(0)), "20 ms of room cannot buy a chunk worth its 12 ms: the waiter goes first");
}

// what this catches (Codex, 2026-11-28): an exploring learner whose choices depend on the units its value is measured
// in. The same two arms, one value measured as is and one a hundred times larger with its declared unit a hundred
// times larger, choose the same arms in the same order.
#[test]
fn the_exploring_learner_chooses_the_same_under_a_rescaled_value_unit() {
    #[derive(Debug, Clone, Copy)]
    struct Arms<const C: u32>;
    impl<const C: u32> UseCase for Arms<C> {
        type Situation = ();
        type Action = u8;
        type Outcome = (f64, f64);
        const NAME: &'static str = "arms";
        fn envelope(_: &(), admissible: &mut Vec<u8>) -> Gate<u8> {
            admissible.extend([0, 1]);
            Gate::Choose
        }
    }
    impl<const C: u32> Featured<3, 2> for Arms<C> {
        fn features(_: &(), arm: u8) -> [f64; 3] {
            [1.0, f64::from(u8::from(arm == 0)), f64::from(u8::from(arm == 1))]
        }
        fn measured(&(value, load): &(f64, f64)) -> Option<[f64; 2]> {
            Some([value * f64::from(C), load])
        }
    }
    fn chosen<const C: u32>() -> Vec<u8> {
        let memory = std::num::NonZeroUsize::new(256).expect("test: not zero"); // expect: a literal
        let mut decider = Decider::new(Box::new(LinearUcb::<Arms<C>, 3, 2>::exploring(memory, [f64::from(C), 1.0])), memory);
        let world = |arm: u8| if arm == 0 { (-0.8, 0.2) } else { (-0.1, 0.2) };
        (0..200)
            .filter_map(|_| match decider.decide(&(), &[]) {
                Decided::Act(id, arm) => {
                    assert!(decider.outcome(id, world(arm)).is_some(), "each decision closes");
                    Some(arm)
                }
                _ => None,
            })
            .collect()
    }
    let (plain, scaled) = (chosen::<1>(), chosen::<100>());
    assert_eq!(plain, scaled, "the same choices whatever the value's units");
    assert!(plain[100..].iter().filter(|&&arm| arm == 1).count() >= 95, "and the better arm is found");
}

// what this catches (the M5, 2026-11-28 02:30 to 02:45Z: 678 waits past the 1 s bound, max 1.645 s, while a
// 158,871-token prompt prefilled at 3.62 ms a fresh token against 1.08 under 40k): a chunk's cost read as a line
// through size alone, so a rate learned from her shallow chunks sized a deep one several times too long. The fit
// recovers the depth part from chunks at varying depths, and a chunk at 158k is sized to the room it is given.
#[test]
fn a_deep_prefill_chunk_is_sized_by_what_its_depth_costs() {
    let (fixed, per_token, depth) = (0.012, 0.0008, 2.0e-8); // ~1 ms a token at 10k, ~4 ms at 158k: the M5's shape
    let took = |n: f64, p: f64| fixed + n * (per_token + depth * (p + n / 2.0));
    let mut fit = ChunkFit::new(Fraction::QUARTER);
    for (n, p) in [(512_u64, 0_u64), (2_048, 4_096), (256, 40_000), (1_024, 90_000), (128, 150_000), (768, 20_000)] {
        fit.observe(Chunk { tokens: n, at: p, took: Duration::from_secs_f64(took(n as f64, p as f64)) });
    }
    let Measured::Value(cost) = fit.fit() else { panic!("test: chunks of varying size and depth fit") };
    assert!((cost.depth - depth).abs() < depth * 1e-6 && (cost.per_token - per_token).abs() < 1e-9 && (cost.fixed - fixed).abs() < 1e-7, "{cost:?}");
    let at = 158_000;
    let deep = Mind {
        phase: Phase::Prefill { remaining: 6_000, at },
        step: hers(Duration::from_secs_f64(cost.per_token_at(at))),
        overhead: hers(Duration::from_secs_f64(cost.fixed)),
        depth: hers(cost.depth),
        ..mind(1, 0)
    };
    let situation = lane::Situation { running: Some(deep), ready: vec![mind(2, 500)], batch_width: 1, background_owed: false };
    let Some(room) = lane::room(&situation, Some(&1)).map(|room| room.as_secs_f64()) else { panic!("test: the waiter has a bound") };
    let chunk = lane::step_tokens(&situation, &deep, BATCH, Margin::None);
    assert!(took(chunk as f64, at as f64) <= room, "the chunk fits her room at her depth: {chunk} tokens, {:.3} s of {room:.3}", took(chunk as f64, at as f64));
    assert!(took(chunk as f64 + 1.0, at as f64) > room, "and is the most that does");
    let shallow = took(chunk as f64, 0.0) / chunk as f64; // the rate a line through her shallow chunks would read
    let by_line = ((room - fixed) / shallow) as u64;
    assert!(took(by_line as f64, at as f64) > room * 2.0, "sized by a shallow rate, the same chunk would overrun the room twice over");
}

// what this catches (the M5, 2026-11-28 05:33Z: four streams bound and not one batched token, because a waiter at her
// bound was served by a switch that left the running mind waiting, and an untried batch looked unsafe to the learned
// policy): with streams beside the running mind, the crowd's most pressed mind is served by a batch with her and the
// other decoding waiters, as many as the streams hold. A mind still prefilling is never in one, and with one stream
// the crowd is served by a switch as before.
#[test]
fn a_crowd_at_the_bound_is_served_by_one_batch_when_the_streams_hold_it() {
    let running = mind(1, 0);
    let crowd = |batch_width| lane::Situation { running: Some(running), ready: vec![mind(2, 950), mind(3, 945), mind(4, 940)], batch_width, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&crowd(4)).0, Gate::Forced(lane::Action::Batch(0b111)), "the three waiters and the running mind in one step");
    assert_eq!(envelope::<Lane<u8>>(&crowd(3)).0, Gate::Forced(lane::Action::Batch(0b011)), "as many as the streams hold, the most pressed first");
    assert_eq!(envelope::<Lane<u8>>(&crowd(1)).0, Gate::Forced(lane::Action::Switch(0)), "one stream: a switch, as before");
    let prefilling = Mind { phase: Phase::Prefill { remaining: 4_000, at: 0 }, ..mind(2, 950) };
    let with_prefill = lane::Situation { running: Some(running), ready: vec![prefilling, mind(3, 945), mind(4, 940)], batch_width: 4, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&with_prefill).0, Gate::Forced(lane::Action::Switch(0)), "a waiter still prefilling is switched to, never batched");
}

// what this catches (the M5, 2026-11-28 06:06 to 06:21Z, Codex: 27 turns, 11,588 tokens, none batched, with four
// streams bound): a batch offered beside the actions it dominates, so the learned policy, uncertain of an action it
// never tried, kept continuing or switching between decoding minds. With decoding minds beside the running one, the
// batch replaces continuing her and switching to a member; a switch to a mind still prefilling stays offered.
#[test]
fn a_batch_replaces_the_continue_and_switches_it_dominates() {
    let running = mind(1, 0);
    let prefilling = Mind { phase: Phase::Prefill { remaining: 4_000, at: 0 }, ..mind(4, 300) };
    let calm = lane::Situation { running: Some(running), ready: vec![mind(2, 300), mind(3, 200), prefilling], batch_width: 4, background_owed: false };
    let (gate, admissible) = envelope::<Lane<u8>>(&calm);
    assert_eq!(gate, Gate::Choose);
    assert_eq!(admissible, vec![lane::Action::Switch(2), lane::Action::Batch(0b011)], "the batch, and a switch to the mind it cannot hold");
    let one_stream = lane::Situation { batch_width: 1, ..calm };
    assert!(envelope::<Lane<u8>>(&one_stream).1.contains(&lane::Action::Continue), "with one stream nothing changes");
}

// what this catches: a whole-or-nothing load that half-applies (Codex on 53718f6b5e): a race's saved state whose
// challenger part is refused must leave the incumbent's learned state as it was, not the saved one.
#[test]
fn a_refused_challenger_leaves_the_incumbent_as_it_was() {
    use super::cases::chunk::{Action, Chunk, Situation};
    use super::{Choice, Policy, PolicyId, Refused, Selection};
    struct Held(&'static str, u8);
    impl Policy<Chunk> for Held {
        fn id(&self) -> PolicyId {
            PolicyId { name: self.0, parameters: 0 }
        }
        fn choose(&mut self, _: &Situation, _: &[Action]) -> Choice {
            Choice { index: 0, expected: None }
        }
        fn save(&self, into: &mut Vec<u8>) {
            into.push(self.1);
        }
        fn load(&mut self, from: &[u8]) -> Result<(), Refused> {
            match from {
                [held] => {
                    self.1 = *held;
                    Ok(())
                }
                _ => Err(Refused::State { algorithm: self.0, bytes: from.len() }),
            }
        }
    }
    let rule = continuum_contest::differentiator::Sequential::new(0.05, 8, 64).expect("test: a rule"); // expect: the test's own precondition
    let mut race = Selection::<Chunk, { super::cases::chunk::FEATURES }, { super::cases::chunk::TARGETS }>::new(Box::new(Held("a", 5)), Box::new(Held("b", 0)), rule, continuum_contest::assign::Seed::new(1)).expect("test: two names"); // expect: the test's own precondition
    let mut before = Vec::new();
    race.save(&mut before);
    // serving "a" with state 9, "b" racing with a state its load refuses (two bytes)
    let mut saved = vec![1, b'a', 1, 1, b'b'];
    saved.extend_from_slice(&1u64.to_le_bytes());
    saved.push(9);
    saved.extend_from_slice(&2u64.to_le_bytes());
    saved.extend_from_slice(&[0, 0]);
    assert!(race.load(&saved).is_err(), "the challenger's part is refused");
    let mut after = Vec::new();
    race.save(&mut after);
    assert_eq!(after, before, "and the incumbent keeps its state (5), not the saved one (9)");
}
