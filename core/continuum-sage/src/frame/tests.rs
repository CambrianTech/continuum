use std::time::Duration;

use super::*;
use continuum_flow::dataflow::InputRevision;
use crate::frame::device::Unified;
use crate::place::{Bytes, Slots, Tokens};

const M5: Unified = Unified::M5_AT_64K;

/// A leaf whose units all cost nothing, with the lever it is given, and whose draw does `extra` more than its unit.
struct Free {
    lever: Lever<Slots>,
    extra: u64,
}

impl Units for Free {
    type Unit = Slots;
    fn lever(&self) -> Lever<Slots> {
        self.lever
    }
    fn cost(&self, _: &[InputRevision], _: Slots) -> Cost {
        Cost::default()
    }
    fn draw(&mut self, unit: Slots) -> Did<Slots> {
        Did { did: Slots(unit.0 + self.extra) }
    }
}

fn free(lever: Lever<Slots>) -> Free {
    Free { lever, extra: 0 }
}

// what this catches: a unit chosen past what the frame granted, or below what the leaf is correct at. The parent
// takes the largest unit the grant holds (304 tokens of prefill in one second at the M5's 304 tok/s), the whole of
// the work when the grant is whole, and nothing when even the least does not fit.
#[test]
fn the_parent_takes_the_largest_unit_the_grant_holds_and_never_below_the_least() {
    let chunk = PrefillChunk { fresh: 1_000, most: 2_048, device: &M5 };
    let second = Grant { time: Duration::from_secs(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], second), Ok(Some(Tokens(304))), "one second holds 304 tokens at 304 tok/s");
    assert_eq!(chunk.unit_within(&[], Grant::WHOLE), Ok(Some(Tokens(1_000))), "the whole grant takes the whole prompt: a unit, never a mode");
    let instant = Grant { time: Duration::from_micros(1), scratch: Bytes(0) };
    assert_eq!(chunk.unit_within(&[], instant), Ok(None), "a grant below one token's time holds nothing: the entry waits, it is not refused");
}

// what this catches: the parent lowering a floor the leaf declared (Codex on #6310: least.min(top) drew below least).
// A remainder below the least is a unit only when the leaf's tail runs; when it waits, nothing is drawn.
#[test]
fn a_remainder_below_the_least_runs_only_when_the_leaf_says_its_tail_runs() {
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(3), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(3))), "the leaf runs its 3-row tail");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(3), tail: Tail::Waits }).unit_within(&[], Grant::WHOLE), Ok(None), "the leaf waits for a least's worth");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(8), left: Slots(6), tail: Tail::Waits }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(6))), "past the least, the largest that fits");
    assert_eq!(free(Lever { least: Slots(4), most: Slots(2), left: Slots(6), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Err(Broken::Misdeclared { least: 4, most: 2 }), "a most below the least is no unit at all");
}

// what this catches: the search overflowing at the top of the quantity (Codex: top + 1 at u64::MAX).
#[test]
fn the_search_reaches_the_top_of_the_quantity_without_overflow() {
    assert_eq!(free(Lever { least: Slots(1), most: Slots(u64::MAX), left: Slots(u64::MAX), tail: Tail::Runs }).unit_within(&[], Grant::WHOLE), Ok(Some(Slots(u64::MAX))));
}

// what this catches: a leaf that does more than its unit, taken as if it had not.
#[test]
fn a_draw_past_its_unit_is_refused() {
    let mut greedy = Free { extra: 1, ..free(Lever { least: Slots(1), most: Slots(4), left: Slots(4), tail: Tail::Runs }) };
    assert_eq!(greedy.run(&[], Grant::WHOLE), Err(Broken::Overdrawn { unit: 4, did: 5 }));
}

// what this catches: a unit that does not fit the room answered only by waiting. A leaf whose unit costs a millisecond
// and ten bytes a unit, in a frame of 100 ms with 300 bytes free: the base offers the 100-unit chunk the time holds and
// the 30-unit chunk that also fits the room, the same level reduced; fit runs the reduced one now, rather than waiting.
#[test]
fn the_base_offers_the_unit_reduced_to_the_room_and_fit_runs_it_now() {
    struct Chunk;
    impl Units for Chunk {
        type Unit = Tokens;
        fn lever(&self) -> Lever<Tokens> {
            Lever { least: Tokens(1), most: Tokens(1_000), left: Tokens(1_000), tail: Tail::Runs }
        }
        fn cost(&self, _: &[InputRevision], unit: Tokens) -> Cost {
            Cost { time: Duration::from_millis(unit.0), scratch: Bytes(unit.0 * 10) }
        }
        fn draw(&mut self, unit: Tokens) -> Did<Tokens> {
            Did { did: unit }
        }
    }
    impl Offers for Chunk {}
    let mut offers = Vec::new();
    assert_eq!(Chunk.offers(&[], Grant { time: Duration::from_millis(100), scratch: Bytes(300) }, &mut offers), Ok(()));
    assert_eq!(offers.iter().map(|offer| (offer.unit, offer.scratch)).collect::<Vec<_>>(), vec![(100, Bytes(1_000)), (30, Bytes(300))]);
    let situation = crate::frame::fit::Situation {
        offers,
        time: Duration::from_millis(100),
        room: Bytes(300),
        freeable: Bytes(0),
        moves: crate::decide::Measured::Unmeasured,
        ours: std::num::NonZeroU64::new(4_000).expect("test: not zero"), // expect: a literal
        bound: Duration::from_secs(1),
        revision: 1,
    };
    let mut admissible = Vec::new();
    let gate = <crate::frame::fit::Fit as crate::decide::UseCase>::envelope(&situation, &mut admissible);
    assert_eq!((gate, admissible.first().copied()), (crate::decide::Gate::Choose, Some(crate::frame::fit::Action::Run(1))), "the reduced chunk runs now");
}

mod fit {
    use std::time::Duration;

    use crate::decide::{Decided, Decider, Gate, Measured, UseCase};
    use crate::frame::fit::{self, Action, Fit, Offer, Outcome, Situation, Wake};
    use crate::place::Bytes;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// An offer at `level` taking `time` and `scratch`, losing `loss`.
    fn offer(level: u8, time: Duration, scratch: Bytes, loss: f64) -> Offer {
        Offer { level, unit: 64, time, scratch, loss: Measured::Value(loss) }
    }

    /// The offers at a frame with `time` left, on a device with nothing free and nothing movable (each test sets the
    /// room it reads with struct update), with 4,000 bytes left to us.
    fn at(offers: Vec<Offer>, time: Duration) -> Situation {
        Situation { offers, time, room: Bytes(0), freeable: Bytes(0), moves: Measured::Value(ms(5)), ours: std::num::NonZeroU64::new(4_000).expect("test: not zero"), bound: Duration::from_secs(1), revision: 7 } // expect: a literal
    }

    fn envelope(situation: &Situation) -> (Gate<Action>, Vec<Action>) {
        let mut admissible = Vec::new();
        let gate = Fit::envelope(situation, &mut admissible);
        (gate, admissible)
    }

    // what this catches: a shortfall answered "nothing fits". The finest level that fits now runs; one that fits only
    // after moves is offered after it; a coarser one that fits now runs before a finer one that must wait on moves.
    #[test]
    fn what_fits_now_runs_finest_first_then_after_moves_then_a_booking() {
        let s = Situation { room: Bytes(400), freeable: Bytes(500), ..at(vec![offer(0, ms(10), Bytes(800), 0.0), offer(1, ms(10), Bytes(300), 0.2)], ms(20)) };
        assert_eq!(envelope(&s), (Gate::Choose, vec![Action::Run(1), Action::AfterMoves(0), Action::Book(Wake::Time)]));
        let mut decider = Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: the baseline is registered"), fit::DECISIONS); // expect: the registry's own name
        assert!(matches!(decider.decide(&s, &[]), Decided::Act(_, Action::Run(1))), "the baseline: least wait, then the finest level");
    }

    // what this catches (Codex, 20:27Z): a time-only shortfall booked on a placer grant that never comes. Its bytes are
    // there; the frame's time is not, so it books on time, the next eligible frame.
    #[test]
    fn a_shortfall_of_time_alone_books_on_time() {
        let s = Situation { room: Bytes(400), ..at(vec![offer(0, ms(30), Bytes(100), 0.0)], ms(20)) };
        assert_eq!(envelope(&s), (Gate::Choose, vec![Action::Book(Wake::Time)]));
        let short = Situation { room: Bytes(400), ..at(vec![offer(0, ms(10), Bytes(900), 0.0)], ms(20)) };
        assert_eq!(envelope(&short), (Gate::Choose, vec![Action::Book(Wake::Bytes)]), "short of bytes it books on the placer's grant");
    }

    // what this catches (Codex): an entry ruled out because its full precision cannot fit. A coarser declared level
    // that fits keeps it in; only when every level is above what the host leaves us is it Infeasible.
    #[test]
    fn infeasible_only_when_every_declared_level_is_above_what_the_host_leaves() {
        let coarse = Situation { room: Bytes(400), ..at(vec![offer(0, ms(10), Bytes(9_000), 0.0), offer(1, ms(10), Bytes(300), 0.4)], ms(20)) };
        assert_eq!(envelope(&coarse), (Gate::Choose, vec![Action::Run(1), Action::Book(Wake::Time)]));
        let none = Situation { room: Bytes(400), ..at(vec![offer(0, ms(10), Bytes(9_000), 0.0), offer(1, ms(10), Bytes(5_000), 0.4)], ms(20)) };
        assert!(matches!(envelope(&none).0, Gate::Defer(deferred) if deferred.need == 5_000.0 && deferred.have == 4_000.0), "{:?}", envelope(&none));
    }

    /// `rounds` decisions on `s` by the algorithm registered as `name`, each closed with what `world` says its action
    /// came to: the actions chosen, in order.
    fn run(name: &'static str, s: &Situation, rounds: usize, world: impl Fn(Action) -> Outcome) -> Vec<Action> {
        let mut decider = Decider::new(fit::algorithms().and_then(|a| a.create(name)).expect("test: a registered algorithm"), fit::DECISIONS); // expect: the registry's own names
        let mut chosen = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            let Decided::Act(id, action) = decider.decide(s, &[]) else { continue };
            assert!(decider.outcome(id, world(action)).is_some(), "each decision closes");
            chosen.push(action);
        }
        chosen
    }

    fn outcome(waited: f64, redecided: u32, bound: Duration) -> Outcome {
        Outcome { waited: bound.mul_f64(waited), loss: Measured::Value(0.0), redecided, bound }
    }

    /// The situation whose envelope offers waiting on moves first, then booking on time.
    fn moves_or_book() -> Situation {
        let s = Situation { room: Bytes(400), freeable: Bytes(500), ..at(vec![offer(0, ms(10), Bytes(800), 0.0)], ms(20)) };
        assert_eq!(envelope(&s), (Gate::Choose, vec![Action::AfterMoves(0), Action::Book(Wake::Time)]));
        s
    }

    // what this catches (Joel, 2026-11-28: "the grantor then should start to learn to make less mistakes at first
    // guess"; Codex's lock-in case): a grantor that repeats a first guess its outcomes keep refuting. Waiting for moves
    // never lands in time (decided twice more, 0.8 of her bound); booking on time serves first time (0.1). The baseline
    // and the incumbent learner (its optimism is its residual, zero in a world this exact) guess moves every time;
    // the exploring candidate tries booking and keeps it.
    #[test]
    fn the_exploring_learner_abandons_a_refuted_first_guess_where_the_incumbent_locks_in() {
        let s = moves_or_book();
        let bound = s.bound;
        let world = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
        let mistakes = |chosen: &[Action]| chosen.iter().filter(|action| matches!(action, Action::AfterMoves(_))).count();
        assert_eq!(mistakes(&run("baseline", &s, 400, world)[300..]), 100, "the baseline repeats its first guess");
        assert_eq!(mistakes(&run(crate::decide::LINEAR_UCB, &s, 400, world)[300..]), 100, "the incumbent locks in");
        let candidate = run(crate::decide::LINEAR_UCB_EXPLORING, &s, 400, world);
        assert!(mistakes(&candidate[300..]) <= 5, "the candidate abandons it: {} of its last 100", mistakes(&candidate[300..]));
    }

    // what this catches (Codex): exploration that abandons a good first guess for an untried action that is truly
    // worse. Here moves serve well (0.1 of her bound, first time) and booking badly (0.9): the candidate may try
    // booking, finds it worse, and comes back.
    #[test]
    fn the_exploring_learner_returns_from_a_truly_worse_untried_action() {
        let s = moves_or_book();
        let bound = s.bound;
        let world = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.1, 0, bound) } else { outcome(0.9, 0, bound) };
        let chosen = run(crate::decide::LINEAR_UCB_EXPLORING, &s, 400, world);
        let booked = chosen[300..].iter().filter(|action| matches!(action, Action::Book(_))).count();
        assert!(booked <= 5, "back on the better first guess: booked {booked} of its last 100");
    }

    // what this catches (Joel, 2026-11-28: the ideal is "not a stable equilibrium but instead depend[s] on the work
    // itself"): a grantor that converges once and cannot follow the work when it changes. For 300 decisions booking
    // serves better; then the work changes and moves serve better: in the last 100 the candidate has followed.
    #[test]
    fn the_exploring_learner_follows_the_work_when_the_better_choice_changes() {
        let s = moves_or_book();
        let bound = s.bound;
        let round = std::cell::Cell::new(0usize);
        let world = |action: Action| {
            round.set(round.get() + 1);
            let moves_better = round.get() > 300;
            match (matches!(action, Action::AfterMoves(_)), moves_better) {
                (true, true) | (false, false) => outcome(0.1, 0, bound),
                _ => outcome(0.8, 2, bound),
            }
        };
        let chosen = run(crate::decide::LINEAR_UCB_EXPLORING, &s, 600, world);
        let before = chosen[200..300].iter().filter(|action| matches!(action, Action::Book(_))).count();
        let after = chosen[500..].iter().filter(|action| matches!(action, Action::AfterMoves(_))).count();
        println!("booked {before} of 100 before the change; waited on moves {after} of the last 100 after it");
        assert!(before >= 95 && after >= 95, "booked {before} of 100 before; moves {after} of the last 100 after");
    }

    // what this catches (Codex on 3bd37d50e3): a checkpoint loaded as its own by a learner it does not belong to. The
    // candidate trained on the lock-in world saves its identity with its state: it restores into a fresh candidate of
    // the same units (choices identical); the incumbent's same-shaped model bytes, and the candidate's own under other
    // units, are refused whole, and the refused learner's choices and state are what they were.
    #[test]
    fn a_learners_checkpoint_restores_only_into_its_own_identity_and_a_refusal_changes_nothing() {
        use crate::decide::{LinearUcb, Policy};
        type Learner = LinearUcb<Fit, { fit::FEATURES }, { fit::TARGETS }>;
        let s = moves_or_book();
        let bound = s.bound;
        let mut admissible = Vec::new();
        assert_eq!(Fit::envelope(&s, &mut admissible), Gate::Choose);
        let units = [fit::VALUE_UNIT, fit::LOAD_UNIT];
        let mut trained = Learner::exploring(fit::DECISIONS, units);
        let mut incumbent = Learner::new(fit::DECISIONS);
        let mut decider = Decider::new(Box::new(Learner::exploring(fit::DECISIONS, units)), fit::DECISIONS);
        for _ in 0..50 {
            let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
            let world = if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
            assert!(decider.outcome(id, world).is_some(), "each decision closes");
        }
        assert_eq!(crate::decide::replay(decider.records().map(|record| (&s, record)), &mut trained).len(), 50, "every record replayed");
        assert_eq!(crate::decide::replay(decider.records().map(|record| (&s, record)), &mut incumbent).len(), 50, "every record replayed");
        let (mut candidate_bytes, mut incumbent_bytes) = (Vec::new(), Vec::new());
        trained.save(&mut candidate_bytes);
        incumbent.save(&mut incumbent_bytes);

        let mut restored = Learner::exploring(fit::DECISIONS, units);
        assert_eq!(restored.load(&candidate_bytes), Ok(()));
        assert_eq!(restored.choose(&s, &admissible), trained.choose(&s, &admissible), "restored, it chooses as it did");

        let mut refusing = Learner::exploring(fit::DECISIONS, units);
        assert_eq!(refusing.load(&candidate_bytes), Ok(()));
        let (before, mut kept) = (refusing.choose(&s, &admissible), Vec::new());
        refusing.save(&mut kept);
        assert!(refusing.load(&incumbent_bytes).is_err(), "the incumbent's model bytes are not the candidate's");
        let mut other_units = Learner::exploring(fit::DECISIONS, [fit::VALUE_UNIT * 2.0, fit::LOAD_UNIT]);
        assert!(other_units.load(&candidate_bytes).is_err(), "the candidate under other units is another learner");
        assert!(incumbent.load(&candidate_bytes).is_err(), "nor is the candidate's checkpoint the incumbent's");
        let mut after = Vec::new();
        refusing.save(&mut after);
        assert_eq!((refusing.choose(&s, &admissible), after), (before, kept.clone()), "a refused restore leaves its choices and state as they were");
        // a corrupted span (NaN, or past the ceiling) with otherwise valid model bytes is refused, nothing changed
        let span_at = crate::decide::LINEAR_UCB_EXPLORING.len() + 8 * fit::TARGETS;
        for corrupt in [f64::NAN, f64::INFINITY, 1.0e12] {
            let mut bytes = candidate_bytes.clone();
            bytes[span_at..span_at + 8].copy_from_slice(&corrupt.to_le_bytes());
            assert!(refusing.load(&bytes).is_err(), "a span of {corrupt} is refused");
        }
        let mut last = Vec::new();
        refusing.save(&mut last);
        assert_eq!((refusing.choose(&s, &admissible), last), (before, kept), "and changes nothing");
    }

    // what this catches (Joel, 2026-11-28: "Let's see it kick ass and self improve"): a system that only gets better
    // when someone picks its algorithm. Selection serves the incumbent with the exploring candidate beside it, every
    // closed record teaching both:
    // - the lock-in world: the candidate's exploration teaches the incumbent too, so the refuted guess stops for both
    //   (the incumbent alone repeats it 100 of 100); their scores are alike, so the incumbent keeps serving;
    // - the work changes at decision 300: the shared records keep both current, and the system follows the change.
    #[test]
    fn selection_keeps_the_equilibrium_and_promotes_the_learner_that_follows_the_work() {
        use crate::decide::SELECTION;
        let s = moves_or_book();
        let bound = s.bound;
        let lock_in = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
        let chosen = run(SELECTION, &s, 400, lock_in);
        let refuted = |chosen: &[Action]| chosen.iter().filter(|action| matches!(action, Action::AfterMoves(_))).count();
        println!("lock-in: refuted guesses {} in the first 100, {} in the last 100", refuted(chosen.split_at(100).0), refuted(&chosen[300..]));
        assert!(refuted(chosen.split_at(100).0) <= 5 && refuted(&chosen[300..]) == 0, "the mistakes stop for both");

        let round = std::cell::Cell::new(0usize);
        let mut decider = Decider::new(fit::algorithms().and_then(|a| a.create(SELECTION)).expect("test: registered"), fit::DECISIONS); // expect: the registry's own name
        let mut chosen = Vec::new();
        for _ in 0..900 {
            let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
            round.set(round.get() + 1);
            let right = matches!(action, Action::AfterMoves(_)) == (round.get() > 300);
            assert!(decider.outcome(id, if right { outcome(0.1, 0, bound) } else { outcome(0.8, 2, bound) }).is_some(), "each decision closes");
            chosen.push(right);
        }
        let wrong = chosen[chosen.len() - 100..].iter().filter(|right| !**right).count();
        println!("after the change: {wrong} wrong in the last 100, no one choosing");
        assert_eq!(wrong, 0, "the work changed and the system followed it");
    }

    // what this catches: selection that never promotes, or keeps a worse challenger. On the same records, a baseline
    // incumbent (it does not learn: it repeats the envelope's first, the refuted guess) loses to the exploring
    // candidate, which is promoted and then chooses every decision; with the two reversed, the baseline challenger is
    // retired as worse and the candidate keeps serving.
    #[test]
    fn selection_promotes_a_better_challenger_and_retires_a_worse_one() {
        use crate::decide::{Baseline, Policy, Selection, LINEAR_UCB_EXPLORING};
        let s = moves_or_book();
        let bound = s.bound;
        let lock_in = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
        let rule = continuum_contest::differentiator::Sequential::new(0.05, fit::FEATURES as u64, fit::DECISIONS.get() as u64).expect("test: a supported rule"); // expect: the fit's own constants
        let seed = || continuum_contest::assign::Seed::new(7);
        let candidate = || -> Box<dyn Policy<Fit>> { fit::algorithms().and_then(|a| a.create(LINEAR_UCB_EXPLORING)).expect("test: registered") }; // expect: the registry's own name
        let choosers = |selection: Selection<Fit, { fit::FEATURES }, { fit::TARGETS }>| -> Vec<&'static str> {
            let mut decider = Decider::new(Box::new(selection), fit::DECISIONS);
            for _ in 0..200 {
                let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
                assert!(decider.outcome(id, lock_in(action)).is_some(), "each decision closes");
            }
            decider.records().map(|record| record.policy.name).collect()
        };
        let promoted = choosers(Selection::new(Box::new(Baseline), candidate(), rule, seed()).expect("test: distinct names")); // expect: the test's own contestants
        assert!(promoted.split_at(8).0.chunks(2).all(|pair| pair.contains(&"baseline") && pair.contains(&LINEAR_UCB_EXPLORING)), "each block of two decisions has both, in a seeded order");
        assert!(promoted[100..].iter().all(|name| *name == LINEAR_UCB_EXPLORING), "the better challenger is promoted and serves alone");
        let retired = choosers(Selection::new(candidate(), Box::new(Baseline), rule, seed()).expect("test: distinct names")); // expect: the test's own contestants
        assert!(retired[100..].iter().all(|name| *name == LINEAR_UCB_EXPLORING), "the worse challenger is retired; the incumbent serves alone");
    }

    // what this catches (Codex on 272b20102a): a slow decision missing from the comparison. Its trial is registered when
    // the decision is issued, so while the first decision's outcome is held open the settled prefix stops there: later
    // fast outcomes, however many, cannot carry a verdict across the gap, and both contestants keep choosing. When the
    // held outcome lands, the better challenger is promoted.
    #[test]
    fn a_decision_held_open_blocks_the_verdict_until_it_lands() {
        use crate::decide::{Baseline, Selection, LINEAR_UCB_EXPLORING};
        let s = moves_or_book();
        let bound = s.bound;
        let lock_in = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
        let rule = continuum_contest::differentiator::Sequential::new(0.05, fit::FEATURES as u64, fit::DECISIONS.get() as u64).expect("test: a supported rule"); // expect: the fit's own constants
        let candidate = fit::algorithms().and_then(|a| a.create(LINEAR_UCB_EXPLORING)).expect("test: registered"); // expect: the registry's own name
        let selection = Selection::new(Box::new(Baseline), candidate, rule, continuum_contest::assign::Seed::new(7)).expect("test: distinct names"); // expect: the test's own contestants
        let mut decider = Decider::new(Box::new(selection), fit::DECISIONS);
        let Decided::Act(held, held_action) = decider.decide(&s, &[]) else { return };
        for _ in 0..200 {
            let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
            assert!(decider.outcome(id, lock_in(action)).is_some(), "each later decision closes");
        }
        let names = |decider: &Decider<Fit>| decider.records().skip(150).map(|record| record.policy.name).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(names(&decider).len(), 2, "with the first decision open, nothing is promoted: both still choose");
        assert!(decider.outcome(held, lock_in(held_action)).is_some(), "the held outcome lands");
        for _ in 0..200 {
            let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
            assert!(decider.outcome(id, lock_in(action)).is_some(), "each decision closes");
        }
        let last: Vec<&str> = decider.records().map(|record| record.policy.name).collect();
        assert!(last.split_at(last.len() - 100).1.iter().all(|name| *name == LINEAR_UCB_EXPLORING), "then the better challenger is promoted");
    }

    // what this catches (Codex, 2026-11-29): a fit outcome whose loss is not measured blocking every later comparison
    // (its trial was opened at issuance and never closed). Every fifth outcome, on both arms, has no measured loss: each
    // closes its trial as unmeasured, the settled prefix passes it, the missingness is alike, and the better challenger
    // is still promoted.
    #[test]
    fn unmeasured_fit_outcomes_close_their_trials_and_the_verdict_still_comes() {
        use crate::decide::{Baseline, Selection, LINEAR_UCB_EXPLORING};
        let s = moves_or_book();
        let bound = s.bound;
        let rule = continuum_contest::differentiator::Sequential::new(0.05, fit::FEATURES as u64, fit::DECISIONS.get() as u64).expect("test: a supported rule"); // expect: the fit's own constants
        let candidate = fit::algorithms().and_then(|a| a.create(LINEAR_UCB_EXPLORING)).expect("test: registered"); // expect: the registry's own name
        let selection = Selection::new(Box::new(Baseline), candidate, rule, continuum_contest::assign::Seed::new(7)).expect("test: distinct names"); // expect: the test's own contestants
        let mut decider = Decider::new(Box::new(selection), fit::DECISIONS);
        for n in 0..400u32 {
            let Decided::Act(id, action) = decider.decide(&s, &[]) else { continue };
            let mut closed = if matches!(action, Action::AfterMoves(_)) { outcome(0.8, 2, bound) } else { outcome(0.1, 0, bound) };
            if n % 5 == 0 {
                closed.loss = Measured::Unmeasured;
            }
            assert!(decider.outcome(id, closed).is_some(), "each decision closes");
        }
        let names: Vec<&str> = decider.records().map(|record| record.policy.name).collect();
        assert!(names.split_at(names.len() - 100).1.iter().all(|name| *name == LINEAR_UCB_EXPLORING), "the verdict came: the better challenger serves alone");
    }

    // what this catches (Codex, 2026-11-29): a decision capture that writes only on completion, losing work still running
    // at a window's end and leaking its later outcome into that window's replay. Issue A, issue B, close B unmeasured,
    // end the window, close A: the window's replay at its cutoff shows A pending and B terminal-unmeasured, as the live
    // decider saw them; the next window shows A carried in; a window that dropped its final event is refused for replay.
    #[test]
    fn a_decision_capture_shows_each_window_as_the_decider_saw_it_at_its_cutoff() {
        use crate::decide::capture::{at_cutoff, retained::Retained, Key, Run, Sink, Standing};
        let s = moves_or_book();
        let bound = s.bound;
        let kept = std::sync::Arc::new(Retained::<Fit>::new(std::num::NonZeroUsize::new(64).expect("test: not zero"))); // expect: a literal
        let sink: Sink<Fit> = std::sync::Arc::clone(&kept) as Sink<Fit>;
        let mut decider = Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: registered"), fit::DECISIONS).capturing(&sink); // expect: the registry's own name
        let (Decided::Act(a, _), Decided::Act(b, _)) = (decider.decide(&s, &[]), decider.decide(&s, &[])) else { return };
        let unmeasured = Outcome { loss: Measured::Unmeasured, ..outcome(0.1, 0, bound) };
        assert!(decider.outcome(b, unmeasured).is_some());
        let first = kept.ring.drain().complete().expect("test: nothing dropped in the first window"); // expect: the ring holds three events
        assert!(decider.outcome(a, outcome(0.2, 0, bound)).is_some(), "A closes after the window ended");
        let second = kept.ring.drain().complete().expect("test: nothing dropped in the second window"); // expect: one event

        let seen = at_cutoff(first.events().iter().map(|stamped| (stamped.at, &stamped.event)), first.to());
        assert_eq!(seen.len(), 2);
        assert!(matches!(&seen[0], (key, Standing::Pending(_)) if *key == Key { run: Run(0), id: a }), "A still running at the cutoff: {:?}", seen[0]);
        assert!(matches!(&seen[1], (key, Standing::Terminal(_, outcome)) if key.id == b && outcome.loss == Measured::Unmeasured), "B finished unmeasured: {:?}", seen[1]);
        let later = at_cutoff(second.events().iter().map(|stamped| (stamped.at, &stamped.event)), second.to());
        assert!(matches!(later.as_slice(), [(key, Standing::CarriedIn(_))] if key.id == a), "the next window carries A in: {later:?}");

        // a rebuilt decider on the same sink numbers its decisions from zero again: its run keeps them apart
        let mut rebuilt = Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: registered"), fit::DECISIONS).capturing(&sink); // expect: the registry's own name
        let Decided::Act(again, _) = rebuilt.decide(&s, &[]) else { return };
        assert_eq!(again, a, "a rebuilt decider's first id is the first decider's");
        let third = kept.ring.drain().complete().expect("test: nothing dropped"); // expect: one event
        let rebuilt_seen = at_cutoff(third.events().iter().map(|stamped| (stamped.at, &stamped.event)), third.to());
        assert!(matches!(rebuilt_seen.as_slice(), [(key, Standing::Pending(_))] if *key == Key { run: Run(1), id: a }), "its own run: {rebuilt_seen:?}");

        let tiny = std::sync::Arc::new(Retained::<Fit>::new(std::num::NonZeroUsize::MIN));
        let mut dropping = Decider::new(fit::algorithms().and_then(|a| a.create("baseline")).expect("test: registered"), fit::DECISIONS).capturing(&(std::sync::Arc::clone(&tiny) as Sink<Fit>)); // expect: the registry's own name
        let Decided::Act(c, _) = dropping.decide(&s, &[]) else { return };
        assert!(dropping.outcome(c, outcome(0.1, 0, bound)).is_some());
        assert!(tiny.ring.drain().complete().is_err(), "a window whose final event was dropped is not replayable");
    }

    // what this catches (Codex on 272b20102a): two variants of one algorithm pooled into one arm. Until a configuration
    // carries its own immutable revision, contestants of one name are refused.
    #[test]
    fn two_contestants_of_one_name_are_refused() {
        use crate::decide::{Alias, Baseline, Selection};
        let rule = continuum_contest::differentiator::Sequential::new(0.05, fit::FEATURES as u64, fit::DECISIONS.get() as u64).expect("test: a supported rule"); // expect: the fit's own constants
        let alias = Selection::<Fit, { fit::FEATURES }, { fit::TARGETS }>::new(Box::new(Baseline), Box::new(Baseline), rule, continuum_contest::assign::Seed::new(7));
        assert!(matches!(alias, Err(Alias { name: "baseline" })));
    }

    // what this catches (Codex): a tight load bound no action keeps. Both are decided again before they run (moves
    // three times, booking twice): nothing is feasible, so the candidate takes the lower measured load, never the
    // tried one only for being tried, and never leaves the envelope.
    #[test]
    fn under_a_load_no_action_keeps_the_candidate_takes_the_lower_measured_one() {
        let s = moves_or_book();
        let bound = s.bound;
        let world = |action: Action| if matches!(action, Action::AfterMoves(_)) { outcome(0.1, 3, bound) } else { outcome(0.1, 2, bound) };
        let chosen = run(crate::decide::LINEAR_UCB_EXPLORING, &s, 400, world);
        assert!(chosen.iter().all(|action| matches!(action, Action::AfterMoves(0) | Action::Book(Wake::Time))), "only what the envelope offered");
        let booked = chosen[300..].iter().filter(|action| matches!(action, Action::Book(_))).count();
        assert!(booked >= 95, "the lower load: booked {booked} of its last 100");
    }
}

mod placed {
    use crate::frame::placed::{Arbiter, Placed, Standing};
    use crate::place::{Act, AskId, Bytes, Domain, Generation, Need, Owner};

    /// The frame's scratch on one device.
    struct Scratch;
    impl Domain for Scratch {
        type Place = ();
        type Quantity = Bytes;
        const NAME: &'static str = "test-frame-scratch";
        const ASKS: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("test/frame/asks");
        const SHORT: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("test/frame/short");
    }

    fn entry(owner: u64) -> Placed<Scratch> {
        Placed::new(AskId { owner: Owner(owner), seq: 1 }, Generation(1), ())
    }

    fn device(bytes: u64) -> Arbiter<Scratch> {
        let mut arbiter = Arbiter::default();
        arbiter.capacity((), Bytes(bytes), Bytes(bytes));
        arbiter
    }

    // what this catches: two entries granted the same bytes, a booking that never wakes, a floor above the device
    // answered as a wait, and a grant reported at the revision it was read instead of the one it happened at (Codex on
    // bd08ea140a). The ledger is the one arbiter: the first fits at revision 1; the second, short, waits; the room grows
    // at revision 2 and the second is granted there; read again after revision 3, it still says 2.
    #[test]
    fn a_grant_keeps_the_revision_it_happened_at_and_the_ledger_never_grants_bytes_twice() {
        let mut arbiter = device(1_000);
        let (mut a, mut b) = (entry(1), entry(2));
        a.ask(&mut arbiter, Bytes(600), 1);
        b.ask(&mut arbiter, Bytes(600), 1);
        assert_eq!(a.standing(&arbiter), Some(Standing::Granted { revision: 1 }));
        assert_eq!(b.standing(&arbiter), Some(Standing::Waiting), "the same bytes are never granted twice");
        assert_eq!(b.room(&arbiter).map(|room| room.bytes()), Some((Bytes(400), Bytes(1_000))));
        arbiter.capacity((), Bytes(1_200), Bytes(1_200));
        assert_eq!(b.standing(&arbiter), Some(Standing::Granted { revision: 2 }), "granted by the capacity change, at its revision");
        arbiter.capacity((), Bytes(1_300), Bytes(1_300));
        assert_eq!(b.standing(&arbiter), Some(Standing::Granted { revision: 2 }), "read later, the grant keeps its revision");
        a.spent(&mut arbiter);
        assert_eq!(a.standing(&arbiter), None, "spent and forgotten, once");
        let mut huge = entry(3);
        huge.ask(&mut arbiter, Bytes(2_000), 1);
        assert_eq!(huge.standing(&arbiter), Some(Standing::Never { need: Bytes(2_000), capacity: Bytes(1_300) }));
    }

    // what this catches (Codex on bd08ea140a): a waiting entry the lane escalates with the same bytes keeping its old
    // priority. A holding commits 800 of 1,000, elastic down to 200 at priority 5; an entry wanting 600 waits at
    // priority 1 and outranks nothing; raised to 9 with the same bytes, its ask stands (custody kept) and the law asks
    // the holding to shrink for it.
    #[test]
    fn a_waiting_entry_raised_with_the_same_bytes_takes_its_new_priority() {
        let mut arbiter = device(1_000);
        let holder = AskId { owner: Owner(7), seq: 1 };
        arbiter.act(&Act::Prepare { ask: holder, generation: Generation(1), needs: vec![Need { place: (), amount: Bytes(800) }] });
        assert!(arbiter.consume(holder, (), Bytes(800)), "the holder spends what it was granted");
        arbiter.act(&Act::Commit(holder));
        arbiter.act(&Act::Elastic { ask: holder, place: (), floor: Bytes(200), want: Bytes(200), priority: 5 });
        let mut entry = entry(1);
        entry.ask(&mut arbiter, Bytes(600), 1);
        assert_eq!(entry.standing(&arbiter), Some(Standing::Waiting));
        assert_eq!(arbiter.standing(holder), Some(Standing::Granted { revision: 1 }), "priority 1 outranks no holding");
        entry.ask(&mut arbiter, Bytes(600), 9);
        assert_eq!(entry.standing(&arbiter), Some(Standing::Waiting), "the same ask, still waiting: nothing unwound");
        assert!(matches!(arbiter.standing(holder), Some(Standing::AskedToResize { revision: 1, to }) if to.0 <= 400), "{:?}", arbiter.standing(holder));
    }
}
