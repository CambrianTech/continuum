use super::assign::{Assigner, Seed};
use super::differentiator::{Comparison, Differentiator, Needs, Sequential, Side};
use super::history::{Assigned, Attempted, Entry, History, Imported, Journal, Returned};
use super::measure::Observed::{self, Measured};
use super::measure::{Direction, Kind, Measure, Measures};
use super::trial::{Attempt, ContestantId, Island, Regime, Trial, TrialId};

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
        Measure {
            name: "wait",
            unit: "bounds",
            kind: Kind::Bound { limit: 1.0 },
        },
        Measure {
            name: "value",
            unit: "work",
            kind: Kind::Objective {
                direction: Direction::Higher,
            },
        },
    ];
    fn values(&self) -> [f64; 2] {
        [self.wait, self.value]
    }
}

fn contestant(name: &'static str) -> ContestantId {
    ContestantId { name, revision: 1 }
}

/// Trial `seq` on the home island.
fn id(seq: u64) -> TrialId {
    TrialId { island: HOME, seq }
}

const HOME: Island = Island(1);
const PEER: Island = Island(2);

fn trial(seq: u64, of: ContestantId) -> Trial {
    Trial {
        id: id(seq),
        contestant: of,
        situation: 10 + seq,
        regime: Regime(3),
        propensity: 0.5,
    }
}

/// The `seq`th attempt at trial `trial`, run on `node` (its hardware numbered as its island).
fn run(trial: TrialId, seq: u32, node: Island) -> Attempt {
    Attempt {
        trial,
        seq,
        node,
        hardware: Regime(node.0 as u32),
    }
}

/// A standard normal draw (Box-Muller over the seed).
fn normal(seed: &mut Seed) -> f64 {
    let uniform = |seed: &mut Seed| (seed.draw() >> 11) as f64 / (1u64 << 53) as f64;
    let (u, v) = (uniform(seed).max(f64::MIN_POSITIVE), uniform(seed));
    (-2.0 * u.ln()).sqrt() * (2.0 * std::f64::consts::PI * v).cos()
}

// what this catches (Codex, 2026-11-28): a crash between a trial's assignment and its outcome losing the trial or its
// attempt, or restoring them with another id, contestant revision, regime or propensity; and a duplicate or stray
// outcome counted.
#[test]
fn a_crash_restores_every_open_trial_and_attempt_exactly_and_an_outcome_is_accepted_once() {
    let (a, b) = (contestant("a"), contestant("b"));
    let mut history = History::<Memory, 2>::recover(Memory::default());
    assert_eq!(history.assign(trial(1, a)), Assigned::Accepted);
    assert_eq!(history.assign(trial(2, b)), Assigned::Accepted);
    assert_eq!(
        history.assign(trial(2, a)),
        Assigned::Taken,
        "ids are unique"
    );
    assert_eq!(history.attempt(run(id(1), 0, HOME)), Attempted::Accepted);
    assert_eq!(history.attempt(run(id(2), 0, HOME)), Attempted::Accepted);
    assert_eq!(
        history.attempt(run(id(9), 0, HOME)),
        Attempted::Unknown,
        "no attempt at a trial never assigned"
    );
    assert_eq!(
        history.returned(run(id(1), 0, HOME), Measured([0.4, 2.0])),
        Returned::Accepted
    );

    let mut history = History::<Memory, 2>::recover(history.into_journal()); // the crash: only the journal survives
    let open = history.trial(id(2)).cloned();
    assert_eq!(
        open.map(|record| (record.trial, record.runs.len(), record.closed)),
        Some((trial(2, b), 1, None)),
        "restored exactly, its attempt still open"
    );
    assert_eq!(
        history.returned(run(id(2), 0, HOME), Measured([0.9, 1.0])),
        Returned::Accepted,
        "its late outcome lands after the restart"
    );
    assert_eq!(
        history.returned(run(id(2), 0, HOME), Measured([0.1, 9.0])),
        Returned::Duplicate,
        "a duplicate changes nothing"
    );
    assert_eq!(
        history.returned(run(id(7), 0, HOME), Measured([0.1, 9.0])),
        Returned::Unknown,
        "nor one for a trial never assigned"
    );
    let replayed = History::<Memory, 2>::recover(history.into_journal());
    assert_eq!(
        replayed.settled(b).collect::<Vec<_>>(),
        vec![Measured([0.9, 1.0])],
        "and a second restart replays the same"
    );
}

// what this catches (Codex's grid case, 2026-11-28): a lease expiring mid-replay double-counted, or its late result
// lost. The 5090 (home) starts a case; its lease expires and the M5 (peer) retries it and returns first; the 5090's
// result arrives late. One assigned trial, two attempts on two kinds of hardware, counted once; an equal late result
// agrees, a different one is surfaced with both nodes and both outcomes.
#[test]
fn a_retried_case_is_one_trial_with_both_attempts_and_a_late_disagreement_is_surfaced() {
    let a = contestant("a");
    let mut history = History::<Memory, 2>::recover(Memory::default());
    for seq in [1, 2] {
        assert_eq!(history.assign(trial(seq, a)), Assigned::Accepted);
        assert_eq!(
            history.attempt(run(id(seq), 0, HOME)),
            Attempted::Accepted,
            "the 5090 starts it"
        );
        assert_eq!(
            history.attempt(run(id(seq), 1, PEER)),
            Attempted::Accepted,
            "its lease expires; the M5 retries it"
        );
        assert_eq!(
            history.returned(run(id(seq), 1, PEER), Measured([0.5, 3.0])),
            Returned::Accepted,
            "the retry closes the trial"
        );
    }
    assert_eq!(
        history.returned(run(id(1), 0, HOME), Measured([0.5, 3.0])),
        Returned::Agreed,
        "the late first result agrees"
    );
    assert_eq!(
        history.returned(run(id(2), 0, HOME), Measured([0.7, 2.0])),
        Returned::Disagreed {
            closed: Measured([0.5, 3.0]),
            late: Measured([0.7, 2.0])
        }
    );
    assert_eq!(
        history.settled(a).collect::<Vec<_>>(),
        vec![Measured([0.5, 3.0]), Measured([0.5, 3.0])],
        "each trial counted once, by the attempt that closed it"
    );
    let surfaced: Vec<_> = history.disagreements().collect();
    assert_eq!(surfaced.len(), 1);
    assert_eq!(
        (surfaced[0].closed_by, surfaced[0].late),
        (run(id(2), 1, PEER), run(id(2), 0, HOME)),
        "both attempts, both nodes and hardware"
    );
    assert_eq!(
        history.trial(id(2)).map(|record| record.runs.len()),
        Some(2),
        "both attempts kept"
    );
}

// what this catches (Codex): a champion's evidence counted twice when it migrates away and back. The home island's
// trials go to a peer, which adds its own; the peer's records come home: the home trials are not counted again, the
// peer's are added, and an attempt the peer ran at a home trial joins it.
#[test]
fn evidence_that_migrates_home_counts_once() {
    let a = contestant("a");
    let mut home = History::<Memory, 2>::recover(Memory::default());
    for seq in [1, 2] {
        assert_eq!(home.assign(trial(seq, a)), Assigned::Accepted);
        assert_eq!(home.attempt(run(id(seq), 0, HOME)), Attempted::Accepted);
        assert_eq!(
            home.returned(run(id(seq), 0, HOME), Measured([0.4, 1.0 + seq as f64])),
            Returned::Accepted
        );
    }
    let mut peer = History::<Memory, 2>::recover(Memory::default());
    assert_eq!(
        peer.import(home.records()),
        Imported {
            trials: 2,
            attempts: 2,
            outcomes: 2,
            disagreements: 0
        }
    );
    let theirs = TrialId {
        island: PEER,
        seq: 1,
    };
    assert_eq!(
        peer.assign(Trial {
            id: theirs,
            ..trial(1, a)
        }),
        Assigned::Accepted
    );
    assert_eq!(peer.attempt(run(theirs, 0, PEER)), Attempted::Accepted);
    assert_eq!(
        peer.returned(run(theirs, 0, PEER), Measured([0.6, 4.0])),
        Returned::Accepted
    );
    assert_eq!(
        peer.attempt(run(id(1), 1, PEER)),
        Attempted::Accepted,
        "the peer re-ran a home trial"
    );
    assert_eq!(
        peer.returned(run(id(1), 1, PEER), Measured([0.4, 2.0])),
        Returned::Agreed
    );

    let back = home.import(peer.records());
    assert_eq!(
        back,
        Imported {
            trials: 1,
            attempts: 2,
            outcomes: 2,
            disagreements: 0
        },
        "only what the peer added comes home: its own trial, and its re-run of a home trial"
    );
    assert_eq!(
        home.records().len(),
        3,
        "the home trials are not counted again"
    );
    assert_eq!(
        home.trial(id(1)).map(|record| record.runs.len()),
        Some(2),
        "the peer's re-run joins its trial"
    );
    assert_eq!(
        home.import(peer.records()),
        Imported::default(),
        "importing again adds nothing"
    );
}

// what this catches (Codex): a verdict from an arm with no observations.
#[test]
fn an_arm_without_observations_is_insufficient_evidence_never_a_verdict() {
    let rule = Sequential::new(0.05, 4, 64).expect("test: a supported rule"); // expect: the test's own constants
    let some = vec![Measured([0.5, 1.0]); 8];
    assert_eq!(
        <Sequential as Differentiator<Served, 2>>::compare(&rule, &[], &some),
        Comparison::Undecided(Needs::Observations { of: Side::A })
    );
    assert_eq!(
        <Sequential as Differentiator<Served, 2>>::compare(&rule, &some, &[]),
        Comparison::Undecided(Needs::Observations { of: Side::B })
    );
    assert_eq!(
        <Sequential as Differentiator<Served, 2>>::compare(&rule, some.split_at(2).0, &some),
        Comparison::Undecided(Needs::Look { observations: 4 }),
        "before the first look"
    );
}

// what this catches: assignment that is not balanced, not reproducible from its seed, or a fixed alternation. Every
// block of four gives each contestant one trial; the same seed gives the same order; another seed another order.
#[test]
fn assignment_is_balanced_in_every_block_and_reproducible_from_its_seed() {
    let four = vec![
        contestant("a"),
        contestant("b"),
        contestant("c"),
        contestant("d"),
    ];
    let draw = |seed: u64| {
        let mut assigner = Assigner::new(&four, Seed::new(seed), id(1));
        (0..400)
            .filter_map(|_| assigner.assign())
            .collect::<Vec<_>>()
    };
    let drawn = draw(7);
    for block in drawn.chunks(4) {
        let mut names: Vec<_> = block.iter().map(|(_, who)| who.name).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["a", "b", "c", "d"],
            "each contestant once per block"
        );
    }
    assert!(
        drawn.iter().map(|(id, _)| id.seq).eq(1..=400)
            && drawn.iter().all(|(id, _)| id.island == HOME),
        "each trial its own id on its island, in order"
    );
    assert_eq!(drawn, draw(7), "reproducible from its seed");
    assert_ne!(drawn, draw(8), "another seed, another order");
    let orders: std::collections::BTreeSet<Vec<&str>> = drawn
        .chunks(4)
        .map(|block| block.iter().map(|(_, who)| who.name).collect())
        .collect();
    assert!(
        orders.len() > 8,
        "not a fixed alternation: {} distinct block orders",
        orders.len()
    );
}

// what this catches (Codex on 7ef45870c9): a differentiator that promotes by chance when asked often, judged on data a
// late completion can still change. Four identical contestants race 400 times: costs alternate by trial; trials queue
// eight deep and close in random order, so a later trial of an arm often closes before an earlier one (counted, and
// asserted to happen); the history's settled prefix never crosses an open trial; every look a jump in settled outcomes
// crosses is evaluated, for every pair. The family-wise rate of any false promotion stays within its budget (alpha,
// plus three binomial standard errors of the 400 runs).
#[test]
fn an_a_a_race_over_a_whole_shortlist_keeps_its_false_promotion_budget() {
    let four = [
        contestant("a"),
        contestant("b"),
        contestant("c"),
        contestant("d"),
    ];
    let pairs: Vec<(usize, usize)> = (0..4)
        .flat_map(|i| (i + 1..4).map(move |j| (i, j)))
        .collect();
    let alpha = 0.05;
    let rule =
        Sequential::new(alpha / pairs.len() as f64, 16, 512).expect("test: a supported rule"); // expect: the test's own constants
    let looks: Vec<u64> = rule.looks().collect();
    let depth = 8;
    let runs: u32 = 400;
    let (mut false_promotions, mut inversions, mut evaluated) = (0, 0u64, 0u64);
    let mut noise = Seed::new(2026);
    for race in 0..runs {
        let mut history = History::<Memory, 2>::recover(Memory::default());
        let mut assigner = Assigner::new(&four, Seed::new(u64::from(race)), id(1));
        let mut pending: Vec<(TrialId, usize, [f64; 2])> = Vec::new();
        let mut order: [Vec<TrialId>; 4] = Default::default();
        let mut closed = std::collections::HashMap::new();
        let mut settled: [Vec<Observed<2>>; 4] = Default::default();
        let mut judged = vec![0usize; pairs.len()]; // looks already evaluated, per pair
        let mut promoted = false;
        let mut assigned = 0;
        while !promoted && (assigned < 512 * 4 + 64 || !pending.is_empty()) {
            if assigned < 512 * 4 + 64 {
                let Some((id, who)) = assigner.assign() else {
                    break;
                };
                assert_eq!(
                    history.assign(Trial {
                        id,
                        contestant: who,
                        situation: id.seq,
                        regime: Regime(0),
                        propensity: 1.0
                    }),
                    Assigned::Accepted
                );
                assert_eq!(history.attempt(run(id, 0, HOME)), Attempted::Accepted);
                let Some(arm) = four.iter().position(|c| *c == who) else {
                    break;
                };
                order[arm].push(id);
                let cost = if id.seq % 2 == 0 { 0.5 } else { -0.5 }; // alternating cheap and expensive work
                pending.push((
                    id,
                    arm,
                    [
                        0.6 + 0.3 * normal(&mut noise),
                        1.0 + cost + normal(&mut noise),
                    ],
                ));
                assigned += 1;
                if pending.len() < depth {
                    continue; // queue up before anything closes
                }
            }
            let Some(waiting) = std::num::NonZeroUsize::new(pending.len()) else {
                break;
            };
            let (done, arm, outcome) = pending.swap_remove(noise.below(waiting));
            if pending
                .iter()
                .any(|(other, other_arm, _)| *other_arm == arm && *other < done)
            {
                inversions += 1; // a later trial of this arm closed while an earlier one is still open
            }
            assert_eq!(
                history.returned(run(done, 0, HOME), Measured(outcome)),
                Returned::Accepted
            );
            closed.insert(done, outcome);
            while let Some(next) = order[arm]
                .get(settled[arm].len())
                .and_then(|id| closed.get(id))
            {
                settled[arm].push(Measured(*next));
            }
            if let Some(gap) = order[arm].get(settled[arm].len()) {
                assert!(
                    !closed.contains_key(gap),
                    "settled stops at the first open trial"
                );
            }
            for (p, &(i, j)) in pairs.iter().enumerate() {
                let held = settled[i].len().min(settled[j].len()) as u64;
                // every look this jump crossed, in order, each on exactly its own prefix
                while let Some(&look) = looks.get(judged[p]).filter(|look| **look <= held) {
                    judged[p] += 1;
                    evaluated += 1;
                    let take = look as usize;
                    let verdict = <Sequential as Differentiator<Served, 2>>::compare(
                        &rule,
                        settled[i].split_at(take).0,
                        settled[j].split_at(take).0,
                    );
                    promoted |= matches!(verdict, Comparison::Better | Comparison::Worse);
                }
            }
        }
        for arm in 0..4 {
            assert!(
                history.settled(four[arm]).eq(settled[arm].iter().copied()),
                "the history's settled prefix is the race's"
            );
        }
        false_promotions += usize::from(promoted);
    }
    let rate = false_promotions as f64 / f64::from(runs);
    let allowed = alpha + 3.0 * (alpha * (1.0 - alpha) / f64::from(runs)).sqrt();
    println!("A/A: {false_promotions} of {runs} races promoted by chance ({rate:.3}, budget {alpha}, allowed {allowed:.3}); {inversions} completions out of order; {evaluated} looks evaluated");
    assert!(
        inversions > u64::from(runs) * 100,
        "completions really were out of order: {inversions}"
    );
    assert!(
        rate <= allowed,
        "false promotion rate {rate:.3} over {allowed:.3}"
    );
}

// what this catches (Codex on 7ef45870c9): a first look too small to have a spread, where one unequal pair is always a
// verdict. The rule refuses it, and a budget or window it cannot calibrate.
#[test]
fn a_sequential_rule_refuses_what_it_cannot_calibrate() {
    use super::differentiator::Unsupported;
    assert_eq!(
        Sequential::new(0.05, 1, 64),
        Err(Unsupported::Warmup { asked: 1 })
    );
    assert_eq!(
        Sequential::new(0.0, 16, 64),
        Err(Unsupported::Alpha { asked: 0.0 })
    );
    assert_eq!(
        Sequential::new(0.05, 16, 8),
        Err(Unsupported::Window {
            warmup: 16,
            window: 8
        })
    );
    assert!(Sequential::new(0.05, Sequential::LEAST_WARMUP, 64).is_ok());
}

// what this catches: a differentiator whose answer moves between looks (asking often becomes looking often). Between
// two looks the answer is the last look's, however many outcomes arrive; it changes only at the next look.
#[test]
fn between_looks_the_answer_is_the_last_looks() {
    let rule = Sequential::new(0.05, 8, 64).expect("test: a supported rule"); // expect: the test's own constants
    let a: Vec<Observed<2>> = (0..40)
        .map(|i| Measured([0.5, 1.0 + f64::from(i % 3)]))
        .collect();
    let b: Vec<Observed<2>> = (0..40)
        .map(|i| Measured([0.5, 1.0 + f64::from(i % 3) + if i >= 8 { 5.0 } else { 0.0 }]))
        .collect();
    let at = |n: usize| {
        <Sequential as Differentiator<Served, 2>>::compare(&rule, a.split_at(n).0, b.split_at(n).0)
    };
    assert!(
        (8..16).all(|n| at(n) == at(8)),
        "between the first and second look, the first look's answer"
    );
    assert_eq!(
        at(15),
        Comparison::Undecided(Needs::Look { observations: 16 })
    );
    assert_eq!(
        at(16),
        Comparison::Better,
        "the difference shows at the next look, not before"
    );
}

// what this catches (Codex on e340d2d353): an import that counts a different outcome than the origin did. The 5090's
// attempt is registered first and the M5's retry second; the M5 returns B first (closing the trial), the 5090 returns a
// different A later. The origin counts B. A fresh import, a re-import and a reopen of the importer's journal must all
// agree with it: the same closing attempt, the same settled outcome, the same disagreement with both attempts.
#[test]
fn an_import_a_reimport_and_a_reopen_agree_with_the_origin_on_what_closed_a_trial() {
    let a = contestant("a");
    let (first_registered, retry) = (run(id(1), 0, HOME), run(id(1), 1, PEER));
    let (b, late_a) = ([0.5, 3.0], [0.7, 2.0]);
    let mut origin = History::<Memory, 2>::recover(Memory::default());
    assert_eq!(origin.assign(trial(1, a)), Assigned::Accepted);
    assert_eq!(origin.attempt(first_registered), Attempted::Accepted);
    assert_eq!(origin.attempt(retry), Attempted::Accepted);
    assert_eq!(
        origin.returned(retry, Measured(b)),
        Returned::Accepted,
        "the M5's retry returns first and closes it"
    );
    assert_eq!(
        origin.returned(first_registered, Measured(late_a)),
        Returned::Disagreed {
            closed: Measured(b),
            late: Measured(late_a)
        }
    );

    let agree = |history: &History<Memory, 2>, label: &str| {
        let record = history.trial(id(1)).cloned();
        assert_eq!(
            record
                .as_ref()
                .and_then(|record| record.closed)
                .map(|closed| closed.by),
            Some(retry),
            "{label}: the same closing attempt"
        );
        assert_eq!(
            history.settled(a).collect::<Vec<_>>(),
            vec![Measured(b)],
            "{label}: the same settled outcome"
        );
        let disagreed: Vec<_> = history.disagreements().collect();
        assert_eq!(disagreed.len(), 1, "{label}: one disagreement");
        assert_eq!(
            (
                disagreed[0].closed_by,
                disagreed[0].closed,
                disagreed[0].late,
                disagreed[0].differed
            ),
            (retry, Measured(b), first_registered, Measured(late_a)),
            "{label}: with both attempts"
        );
    };
    agree(&origin, "the origin");
    let mut fresh = History::<Memory, 2>::recover(Memory::default());
    assert_eq!(
        fresh.import(origin.records()),
        Imported {
            trials: 1,
            attempts: 2,
            outcomes: 2,
            disagreements: 1
        }
    );
    agree(&fresh, "a fresh import");
    assert_eq!(
        fresh.import(origin.records()),
        Imported::default(),
        "a re-import adds nothing"
    );
    agree(&fresh, "after a re-import");
    let reopened = History::<Memory, 2>::recover(fresh.into_journal());
    agree(&reopened, "the importer's journal reopened");
}

// what this catches (Codex, 2026-11-29): a finished outcome that could not be measured read as pending (blocking every
// later comparison) or dropped (hiding an adverse case). Unmeasured is terminal: it closes its trial and the settled
// prefix passes it. Missingness is compared first: an arm whose measured values look better but which leaves a third of
// its outcomes unmeasured is worse.
#[test]
fn an_unmeasured_outcome_is_terminal_and_its_missingness_is_compared_first() {
    let a = contestant("a");
    let mut history = History::<Memory, 2>::recover(Memory::default());
    for seq in [1, 2] {
        assert_eq!(history.assign(trial(seq, a)), Assigned::Accepted);
        assert_eq!(history.attempt(run(id(seq), 0, HOME)), Attempted::Accepted);
    }
    assert_eq!(
        history.returned(run(id(1), 0, HOME), Observed::Unmeasured),
        Returned::Accepted,
        "an unmeasured outcome closes its trial"
    );
    assert_eq!(
        history.returned(run(id(2), 0, HOME), Measured([0.5, 1.0])),
        Returned::Accepted
    );
    assert_eq!(
        history.settled(a).collect::<Vec<_>>(),
        vec![Observed::Unmeasured, Measured([0.5, 1.0])],
        "the settled prefix passes it"
    );

    let rule = Sequential::new(0.05, 8, 64).expect("test: a supported rule"); // expect: the test's own constants
    let ours: Vec<Observed<2>> = (0..32).map(|_| Measured([0.5, 1.0])).collect();
    let theirs: Vec<Observed<2>> = (0..32)
        .map(|i| {
            if i % 3 == 0 {
                Observed::Unmeasured
            } else {
                Measured([0.5, 9.0])
            }
        })
        .collect();
    assert_eq!(
        <Sequential as Differentiator<Served, 2>>::compare(&rule, &ours, &theirs),
        Comparison::Worse,
        "leaving a third unmeasured loses, whatever the rest measure"
    );
}
