use super::super::cases::lane_features::{FEATURES, TARGETS};
use super::*;

// what this catches: a dream swapping at every token, or an urgent act waiting behind a cold copy price.
#[test]
fn a_dream_pays_for_another_dream_but_never_delays_an_urgent_act() {
    let ms = Duration::from_millis;
    let dream = |id| lane::Mind {
        urgency: Urgency::Content, deadline: None, switch_in: hers(ms(162)), on_core: hers(ms(32)), ..mind(id, 194)
    };
    let peers = lane::Situation { running: Some(dream(1)), ready: vec![dream(2)], batch_width: 1, background_owed: false };
    assert_eq!(envelope::<Lane<u8>>(&peers), (Gate::Choose, vec![lane::Action::Continue]));
    let urgent = lane::Mind { urgency: Urgency::Urgent, switch_in: hers(ms(4000)), ..mind(2, 1010) };
    let working = lane::Mind { on_core: hers(ms(32)), ..mind(1, 0) };
    let pressed = lane::Situation { running: Some(working), ready: vec![urgent], ..peers };
    assert_eq!(envelope::<Lane<u8>>(&pressed).0, Gate::Forced(lane::Action::Switch(0)));
}

// what this catches: copy time paying for the next switch. On the 5090 at a8ffaf52e9, an 80 ms copy followed by 24 ms of decoding. The waiting
// mind saw 104 ms pass, but only one token was served before the next offer.
#[test]
fn a_copy_does_not_buy_the_next_voluntary_switch() {
    let ms = Duration::from_millis;
    let offers = |held, waited, price| {
        let running = lane::Mind { switch_in: hers(price), on_core: hers(ms(held)), ..mind(1, 0) };
        let waiter = lane::Mind { switch_in: hers(price), ..mind(2, waited) };
        envelope::<Lane<u8>>(&lane::Situation { running: Some(running), ready: vec![waiter], batch_width: 1, background_owed: false })
    };
    assert_eq!(offers(24, 104, ms(80)), (Gate::Choose, vec![lane::Action::Continue]));
    assert_eq!(offers(96, 176, ms(80)), (Gate::Choose, vec![lane::Action::Continue]), "one copy's worth of service does not earn the next");
    assert!(offers(600, 680, ms(80)).1.contains(&lane::Action::Switch(0)), "a visit worth its copy does");
    assert!(offers(24, 24, Duration::from_micros(10)).1.contains(&lane::Action::Switch(0)));
    assert_eq!(offers(24, 990, ms(80)).0, Gate::Forced(lane::Action::Switch(0)));
}

/// The 5090's contended Core: two decoding minds with `left` tokens to go, one on it for `held` ms, one waiting
/// `waited` ms, a 30 ms step and a 247 ms switch.
#[derive(Clone, Copy)]
struct Contended {
    left: u64,
    held: u64,
    waited: u64,
}

impl Contended {
    fn situation(self) -> lane::Situation<u8> {
        let ms = Duration::from_millis;
        let decoding = |id, waited| lane::Mind { remaining: hers(self.left), step: hers(ms(30)), switch_in: hers(ms(247)), ..mind(id, waited) };
        lane::Situation { running: Some(lane::Mind { on_core: hers(ms(self.held)), ..decoding(1, 0) }), ready: vec![decoding(2, self.waited)], batch_width: 1, background_owed: false }
    }
}

/// The learner after 2,400 of that Core's steps, each `slowed` by how long the waiter had waited.
fn taught(slowed: impl Fn(Duration) -> f64) -> LinearUcb<Lane<u8>, FEATURES, TARGETS> {
    let ms = Duration::from_millis;
    let mut policy = LinearUcb::<Lane<u8>, FEATURES, TARGETS>::new(lane::DECISIONS);
    let mut decided = 0;
    // a mind near her end is met early in a hold, a mind far from it at every age of one
    for round in 0..400_u64 {
        for (left, held, waited) in [(2, 30, 60), (9, 60, 120), (2_000, 268, 517), (700, 150, 400), (350, 268, 517), (1_200, 90, 700)] {
            let situation = Contended { left: left + round % 3, held, waited }.situation();
            let action = if held >= 247 && round % 4 == 0 { lane::Action::Switch(0) } else { lane::Action::Continue };
            let switching = if action == lane::Action::Continue { Duration::ZERO } else { ms(247) };
            decided += 1;
            let mut record = Record::<Lane<u8>> { id: DecisionId(decided), issued: decided, closed: None, read: Vec::new(), policy: policy.id(), verdict: Verdict::Forced(action), outcome: None, violation: None };
            policy.issued(&record, &situation);
            let engine = switching + ms(30).mul_f64(slowed(ms(waited)));
            record.outcome = Some(lane::Outcome { tokens: Measured::Value(1), engine, waited: lane::Waited::Bounded { wait: ms(waited) + engine, bound: Duration::from_secs(1) }, switching, served: lane::served(1, hers(left + round % 3)) });
            policy.learn(&record);
        }
    }
    policy
}

// what this catches: continuing priced below zero, a rate no step can have, so every switch looked better. The 5090 on
// 78155e1325, 2026-12-17: 599 switches between two decoding minds chosen over continuing, 494 with continuing priced
// negative, each finishing about a ninth of the step before it. Taught on minds with from 2 to 2,000 tokens left, it
// prices both actions at what the steps measure and keeps the mind on the Core.
#[test]
fn continuing_is_never_priced_below_nothing_and_beats_a_dear_switch() {
    let mut policy = taught(|_| 1.0);
    let mut priced = Vec::new();
    for left in [2, 40, 350, 900, 2_000] {
        let situation = Contended { left, held: 268, waited: 517 }.situation();
        policy.estimates(&situation, &[lane::Action::Continue, lane::Action::Switch(0)], &mut priced);
        let (stay, go) = (priced[0], priced[1]);
        let (measured_stay, measured_go) = (1.0 / left as f64 / 0.030, 1.0 / left as f64 / 0.277);
        assert!((stay.mean[0] / measured_stay - 1.0).abs() < 0.1 && (go.mean[0] / measured_go - 1.0).abs() < 0.1, "{left} left: {stay:?} against {measured_stay}, {go:?} against {measured_go}");
        assert_eq!(policy.choose(&situation, &[lane::Action::Continue, lane::Action::Switch(0)]).index, 0, "{left} left: she keeps the Core");
    }
}

// what this catches (Codex on 654774d37c, the same record): a learned correction of the rate, which a
// waiter 374 s past anything that taught it carried to -97.7. Taught on steps that slow as a waiter waits, how long she
// has waited changes no action's value.
#[test]
fn how_long_a_waiter_has_waited_changes_no_steps_value() {
    let policy = taught(|waited| 1.0 + waited.as_secs_f64());
    let (mut priced, mut values) = (Vec::new(), Vec::new());
    for waited in [0, 1_000, 30_000, 374_000] {
        let mut situation = Contended { left: 40, held: 268, waited }.situation();
        situation.running = situation.running.map(|running| lane::Mind { phase: Phase::Prefill { remaining: 40, at: 90_000 }, ..running });
        policy.estimates(&situation, &[lane::Action::Continue, lane::Action::Switch(0)], &mut priced);
        values.push((priced[0].value, priced[1].value));
        // her chunk may be sized differently, so the same rate may differ in its last bit
        let same = |a: f64, b: f64| (a - b).abs() <= a.abs() * 1e-12;
        let (first, now) = (values[0], values[values.len() - 1]);
        assert!(same(first.0, now.0) && same(first.1, now.1) && first.1 > 0.0, "waited {waited} ms: {values:?}");
    }
}

// what this catches: two peers paying a copy for a dozen tokens each. The 5090 on 78155e1325, 2026-12-17 09:26Z, at
// Codex's measured costs (298 and 303 ms a switch, 28.0 and 33.3 ms a token): visits of 11 to 13 tokens, 40 of 40
// switches to one mind forced at the 1 s bound and 32 of 40 to the other chosen. Neither path may end a visit that has
// not earned its copy; a crowd's visit never falls under the copy; a pointer's visit is a few steps.
#[test]
fn a_visit_is_as_long_as_its_copy_and_the_pause_it_costs_are_worth() {
    let ms = Duration::from_millis;
    let bound = Duration::from_secs(1);
    let gate = |held, waited| {
        let kimi = lane::Mind { switch_in: hers(ms(303)), on_core: hers(ms(held)), step: hers(ms(33)), remaining: hers(383), ..mind(1, 0) };
        let sahar = lane::Mind { switch_in: hers(ms(298)), step: hers(ms(28)), remaining: hers(1_591), ..mind(2, waited) };
        envelope::<Lane<u8>>(&lane::Situation { running: Some(kimi), ready: vec![sahar], batch_width: 1, background_owed: false })
    };
    assert_eq!(gate(367, 367), (Gate::Choose, vec![lane::Action::Continue]), "the visit that window gave her: no switch is offered");
    assert_eq!(gate(400, 703).0, Gate::Forced(lane::Action::Continue), "nor forced when the bound nears");
    assert_eq!(gate(1_300, 1_603).0, Gate::Forced(lane::Action::Switch(0)), "a visit worth its copy ends: no one waits for a turn to finish");
    let cost = |visit: Duration| {
        let (t, s) = (visit.as_secs_f64(), 0.3);
        (4.0 * s + (t + 2.0 * s).powi(2)) / t
    };
    let best = lane::visit(std::num::NonZeroU32::MIN, ms(300), bound);
    assert!(cost(best) < cost(best.mul_f64(0.9)) && cost(best) < cost(best.mul_f64(1.1)), "the length that costs least: {best:?}");
    assert!((0..62).all(|more| lane::visit(std::num::NonZeroU32::MIN.saturating_add(more), ms(300), bound) >= ms(300)), "transitions never take more of the Core than service");
    assert!(lane::visit(std::num::NonZeroU32::MIN, Duration::from_micros(51), bound) < ms(26), "a pointer switch is paid for by one step");
}

// what this catches: minds past their bound tie at zero slack, so the first in the list was served every time and the
// last starved (eight minds at 300 ms a switch, simulated 2026-12-17: her first token came at 925 s). The longest wait
// goes next, wherever she stands in the list.
#[test]
fn among_minds_past_their_bound_the_longest_wait_goes_next() {
    let ms = Duration::from_millis;
    let running = lane::Mind { on_core: hers(ms(9_000)), ..mind(1, 0) };
    for (waits, next) in [([4_000, 2_000, 9_000], 2), ([9_000, 2_000, 4_000], 0), ([2_000, 9_000, 4_000], 1)] {
        let ready = waits.iter().zip(2..).map(|(&waited, id)| mind(id, waited)).collect();
        let crowd = lane::Situation { running: Some(running), ready, batch_width: 1, background_owed: false };
        assert_eq!(envelope::<Lane<u8>>(&crowd).0, Gate::Forced(lane::Action::Switch(next)), "waits {waits:?}");
    }
}
