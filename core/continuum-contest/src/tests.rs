use super::assign::{Assigner, Seed};
use super::differentiator::{Comparison, Differentiator, Needs, Sequential, Side};
use super::history::{Assigned, Closed, Entry, History, Journal};
use super::measure::{Direction, Kind, Measure, Measures};
use super::trial::{ContestantId, Regime, Trial, TrialId};

/// The tests' journal: its entries in memory, surviving the history that wrote them (the crash).
#[derive(Default)]
struct Memory(Vec<Entry<2>>);

impl Journal<2> for Memory {
    fn append(&mut self, entry: &Entry<2>) {
        self.0.push(*entry);
    }
    fn entries(&self) -> &[Entry<2>] {
        &self.0
    }
}

/// A wait against a bound of one, then a value to maximize.
#[derive(Debug, Clone, Copy)]
struct Served {
    wait: f64,
    value: f64,
}

impl Measures<2> for Served {
    const DECLARED: [Measure; 2] = [
        Measure { name: "wait", unit: "bounds", kind: Kind::Bound { limit: 1.0 } },
        Measure { name: "value", unit: "work", kind: Kind::Objective { direction: Direction::Higher } },
    ];
    fn values(&self) -> [f64; 2] {
        [self.wait, self.value]
    }
}

fn contestant(name: &'static str) -> ContestantId {
    ContestantId { name, revision: 1 }
}

fn trial(id: u64, of: ContestantId) -> Trial {
    Trial { id: TrialId(id), contestant: of, situation: 10 + id, regime: Regime(3), propensity: 0.5 }
}

/// A standard normal draw (Box-Muller over the seed).
fn normal(seed: &mut Seed) -> f64 {
    let uniform = |seed: &mut Seed| (seed.draw() >> 11) as f64 / (1u64 << 53) as f64;
    let (u, v) = (uniform(seed).max(f64::MIN_POSITIVE), uniform(seed));
    (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
}

// what this catches (Codex, 2026-11-28): a crash between a trial's assignment and its outcome losing the trial, or
// restoring it with another id, contestant revision, regime or propensity; and a duplicate or stray outcome counted.
#[test]
fn a_crash_restores_every_open_trial_exactly_and_an_outcome_is_accepted_once() {
    let (a, b) = (contestant("a"), contestant("b"));
    let mut history = History::<Memory, 2>::recover(Memory::default());
    assert_eq!(history.assign(trial(1, a)), Assigned::Accepted);
    assert_eq!(history.assign(trial(2, b)), Assigned::Accepted);
    assert_eq!(history.assign(trial(2, a)), Assigned::Taken, "ids are unique");
    assert_eq!(history.close(TrialId(1), [0.4, 2.0]), Closed::Accepted);

    let history_after = History::<Memory, 2>::recover(history.into_journal()); // the crash: only the journal survives
    let open = history_after.trial(TrialId(2)).copied();
    assert_eq!(open.map(|record| (record.trial, record.outcome)), Some((trial(2, b), None)), "restored exactly, still open");
    let mut history = history_after;
    assert_eq!(history.close(TrialId(2), [0.9, 1.0]), Closed::Accepted, "its late outcome lands after the restart");
    assert_eq!(history.close(TrialId(2), [0.1, 9.0]), Closed::Duplicate, "a duplicate changes nothing");
    assert_eq!(history.close(TrialId(7), [0.1, 9.0]), Closed::Unknown, "nor does one for a trial never assigned");
    assert_eq!(history.trial(TrialId(2)).and_then(|record| record.outcome), Some([0.9, 1.0]));
    let replayed = History::<Memory, 2>::recover(history.into_journal());
    assert_eq!(replayed.settled(b).collect::<Vec<_>>(), vec![[0.9, 1.0]], "and a second restart replays the same");
}

// what this catches (Codex): a verdict from an arm with no observations.
#[test]
fn an_arm_without_observations_is_insufficient_evidence_never_a_verdict() {
    let rule = Sequential::new(0.05, 4, 64).expect("test: a supported rule"); // expect: the test's own constants
    let some = vec![[0.5, 1.0]; 8];
    assert_eq!(<Sequential as Differentiator<Served, 2>>::compare(&rule, &[], &some), Comparison::Undecided(Needs::Observations { of: Side::A }));
    assert_eq!(<Sequential as Differentiator<Served, 2>>::compare(&rule, &some, &[]), Comparison::Undecided(Needs::Observations { of: Side::B }));
    assert_eq!(<Sequential as Differentiator<Served, 2>>::compare(&rule, some.split_at(2).0, &some), Comparison::Undecided(Needs::Look { observations: 4 }), "before the first look");
}

// what this catches: assignment that is not balanced, not reproducible from its seed, or a fixed alternation. Every
// block of four gives each contestant one trial; the same seed gives the same order; another seed another order.
#[test]
fn assignment_is_balanced_in_every_block_and_reproducible_from_its_seed() {
    let four = vec![contestant("a"), contestant("b"), contestant("c"), contestant("d")];
    let draw = |seed: u64| {
        let mut assigner = Assigner::new(&four, Seed::new(seed), TrialId(1));
        (0..400).filter_map(|_| assigner.assign()).collect::<Vec<_>>()
    };
    let drawn = draw(7);
    for block in drawn.chunks(4) {
        let mut names: Vec<_> = block.iter().map(|(_, who)| who.name).collect();
        names.sort_unstable();
        assert_eq!(names, ["a", "b", "c", "d"], "each contestant once per block");
    }
    assert!(drawn.iter().map(|(id, _)| id.0).eq(1..=400), "each trial its own id, in order");
    assert_eq!(drawn, draw(7), "reproducible from its seed");
    assert_ne!(drawn, draw(8), "another seed, another order");
    let orders: std::collections::BTreeSet<Vec<&str>> = drawn.chunks(4).map(|block| block.iter().map(|(_, who)| who.name).collect()).collect();
    assert!(orders.len() > 8, "not a fixed alternation: {} distinct block orders", orders.len());
}

// what this catches (Codex on 7ef45870c9): a differentiator that promotes by chance when asked often, judged on data a
// late completion can still change. Four identical contestants race 400 times: costs alternate by trial; trials queue
// eight deep and close in random order, so a later trial of an arm often closes before an earlier one (counted, and
// asserted to happen); the history's settled prefix never crosses an open trial; every look a jump in settled outcomes
// crosses is evaluated, for every pair. The family-wise rate of any false promotion stays within its budget (alpha,
// plus three binomial standard errors of the 400 runs).
#[test]
fn an_a_a_race_over_a_whole_shortlist_keeps_its_false_promotion_budget() {
    let four = [contestant("a"), contestant("b"), contestant("c"), contestant("d")];
    let pairs: Vec<(usize, usize)> = (0..4).flat_map(|i| (i + 1..4).map(move |j| (i, j))).collect();
    let alpha = 0.05;
    let rule = Sequential::new(alpha / pairs.len() as f64, 16, 512).expect("test: a supported rule"); // expect: the test's own constants
    let looks: Vec<u64> = rule.looks().collect();
    let depth = 8;
    let runs: u32 = 400;
    let (mut false_promotions, mut inversions, mut evaluated) = (0, 0u64, 0u64);
    let mut noise = Seed::new(2026);
    for run in 0..runs {
        let mut history = History::<Memory, 2>::recover(Memory::default());
        let mut assigner = Assigner::new(&four, Seed::new(u64::from(run)), TrialId(1));
        let mut pending: Vec<(TrialId, usize, [f64; 2])> = Vec::new();
        let mut order: [Vec<TrialId>; 4] = Default::default();
        let mut closed = std::collections::HashMap::new();
        let mut settled: [Vec<[f64; 2]>; 4] = Default::default();
        let mut judged = vec![0usize; pairs.len()]; // looks already evaluated, per pair
        let mut promoted = false;
        let mut assigned = 0;
        while !promoted && (assigned < 512 * 4 + 64 || !pending.is_empty()) {
            if assigned < 512 * 4 + 64 {
                let Some((id, who)) = assigner.assign() else { break };
                assert_eq!(history.assign(Trial { id, contestant: who, situation: id.0, regime: Regime(0), propensity: 1.0 }), Assigned::Accepted);
                let Some(arm) = four.iter().position(|c| *c == who) else { break };
                order[arm].push(id);
                let cost = if id.0 % 2 == 0 { 0.5 } else { -0.5 }; // alternating cheap and expensive work
                pending.push((id, arm, [0.6 + 0.3 * normal(&mut noise), 1.0 + cost + normal(&mut noise)]));
                assigned += 1;
                if pending.len() < depth {
                    continue; // queue up before anything closes
                }
            }
            let Some(waiting) = std::num::NonZeroUsize::new(pending.len()) else { break };
            let (done, arm, outcome) = pending.swap_remove(noise.below(waiting));
            if pending.iter().any(|(other, other_arm, _)| *other_arm == arm && *other < done) {
                inversions += 1; // a later trial of this arm closed while an earlier one is still open
            }
            assert_eq!(history.close(done, outcome), Closed::Accepted);
            closed.insert(done, outcome);
            while let Some(next) = order[arm].get(settled[arm].len()).and_then(|id| closed.get(id)) {
                settled[arm].push(*next);
            }
            if let Some(gap) = order[arm].get(settled[arm].len()) {
                assert!(!closed.contains_key(gap), "settled stops at the first open trial");
            }
            for (p, &(i, j)) in pairs.iter().enumerate() {
                let held = settled[i].len().min(settled[j].len()) as u64;
                // every look this jump crossed, in order, each on exactly its own prefix
                while let Some(&look) = looks.get(judged[p]).filter(|look| **look <= held) {
                    judged[p] += 1;
                    evaluated += 1;
                    let take = look as usize;
                    let verdict = <Sequential as Differentiator<Served, 2>>::compare(&rule, settled[i].split_at(take).0, settled[j].split_at(take).0);
                    promoted |= matches!(verdict, Comparison::Better | Comparison::Worse);
                }
            }
        }
        for arm in 0..4 {
            assert!(history.settled(four[arm]).eq(settled[arm].iter().copied()), "the history's settled prefix is the race's");
        }
        false_promotions += usize::from(promoted);
    }
    let rate = false_promotions as f64 / f64::from(runs);
    let allowed = alpha + 3.0 * (alpha * (1.0 - alpha) / f64::from(runs)).sqrt();
    println!("A/A: {false_promotions} of {runs} races promoted by chance ({rate:.3}, budget {alpha}, allowed {allowed:.3}); {inversions} completions out of order; {evaluated} looks evaluated");
    assert!(inversions > u64::from(runs) * 100, "completions really were out of order: {inversions}");
    assert!(rate <= allowed, "false promotion rate {rate:.3} over {allowed:.3}");
}

// what this catches (Codex on 7ef45870c9): a first look too small to have a spread, where one unequal pair is always a
// verdict. The rule refuses it, and a budget or window it cannot calibrate.
#[test]
fn a_sequential_rule_refuses_what_it_cannot_calibrate() {
    use super::differentiator::Unsupported;
    assert_eq!(Sequential::new(0.05, 1, 64), Err(Unsupported::Warmup { asked: 1 }));
    assert_eq!(Sequential::new(0.0, 16, 64), Err(Unsupported::Alpha { asked: 0.0 }));
    assert_eq!(Sequential::new(0.05, 16, 8), Err(Unsupported::Window { warmup: 16, window: 8 }));
    assert!(Sequential::new(0.05, Sequential::LEAST_WARMUP, 64).is_ok());
}

// what this catches: a differentiator whose answer moves between looks (asking often becomes looking often). Between
// two looks the answer is the last look's, however many outcomes arrive; it changes only at the next look.
#[test]
fn between_looks_the_answer_is_the_last_looks() {
    let rule = Sequential::new(0.05, 8, 64).expect("test: a supported rule"); // expect: the test's own constants
    let a: Vec<[f64; 2]> = (0..40).map(|i| [0.5, 1.0 + f64::from(i % 3)]).collect();
    let b: Vec<[f64; 2]> = (0..40).map(|i| [0.5, 1.0 + f64::from(i % 3) + if i >= 8 { 5.0 } else { 0.0 }]).collect();
    let at = |n: usize| <Sequential as Differentiator<Served, 2>>::compare(&rule, a.split_at(n).0, b.split_at(n).0);
    assert!((8..16).all(|n| at(n) == at(8)), "between the first and second look, the first look's answer");
    assert_eq!(at(15), Comparison::Undecided(Needs::Look { observations: 16 }));
    assert_eq!(at(16), Comparison::Better, "the difference shows at the next look, not before");
}
