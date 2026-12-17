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
    assert!(offers(96, 176, ms(80)).1.contains(&lane::Action::Switch(0)));
    assert!(offers(24, 24, Duration::from_micros(10)).1.contains(&lane::Action::Switch(0)));
    assert_eq!(offers(24, 990, ms(80)).0, Gate::Forced(lane::Action::Switch(0)));
}

// what this catches: continuing priced below zero, a rate no step can have, so every switch looked better. The 5090 on
// 78155e1325, 2026-12-17: 599 switches between two decoding minds chosen over continuing, 494 with continuing priced
// negative, each finishing about a ninth of the step before it. Taught on minds with from 2 to 2,000 tokens left, it
// prices both actions at what the steps measure and keeps the mind on the Core.
#[test]
fn continuing_is_never_priced_below_nothing_and_beats_a_dear_switch() {
    let ms = Duration::from_millis;
    let (step, copy) = (ms(30), ms(247));
    let at = |left: u64, held: u64, waited: u64| {
        let decoding = |id, waited| lane::Mind { remaining: hers(left), step: hers(step), switch_in: hers(copy), ..mind(id, waited) };
        lane::Situation { running: Some(lane::Mind { on_core: hers(ms(held)), ..decoding(1, 0) }), ready: vec![decoding(2, waited)], batch_width: 1, background_owed: false }
    };
    let mut policy = LinearUcb::<Lane<u8>, FEATURES, TARGETS>::new(lane::DECISIONS);
    let mut taught = 0;
    // a mind near her end is met early in a hold, a mind far from it at every age of one
    for round in 0..400_u64 {
        for (left, held, waited) in [(2, 30, 60), (9, 60, 120), (2_000, 268, 517), (700, 150, 400), (350, 268, 517), (1_200, 90, 700)] {
            let situation = at(left + round % 3, held, waited);
            let action = if held >= 247 && round % 4 == 0 { lane::Action::Switch(0) } else { lane::Action::Continue };
            let switching = if action == lane::Action::Continue { Duration::ZERO } else { copy };
            taught += 1;
            let mut record = Record::<Lane<u8>> { id: DecisionId(taught), issued: taught, closed: None, read: Vec::new(), policy: policy.id(), verdict: Verdict::Forced(action), outcome: None, violation: None };
            policy.issued(&record, &situation);
            let engine = switching + step;
            record.outcome = Some(lane::Outcome { tokens: Measured::Value(1), engine, waited: lane::Waited::Bounded { wait: ms(waited) + engine, bound: Duration::from_secs(1) }, switching, served: lane::served(1, hers(left + round % 3)) });
            policy.learn(&record);
        }
    }
    let mut priced = Vec::new();
    for left in [2, 40, 350, 900, 2_000] {
        let situation = at(left, 268, 517);
        policy.estimates(&situation, &[lane::Action::Continue, lane::Action::Switch(0)], &mut priced);
        let (stay, go) = (priced[0], priced[1]);
        let (measured_stay, measured_go) = (1.0 / left as f64 / 0.030, 1.0 / left as f64 / 0.277);
        assert!((stay.mean[0] / measured_stay - 1.0).abs() < 0.1 && (go.mean[0] / measured_go - 1.0).abs() < 0.1, "{left} left: {stay:?} against {measured_stay}, {go:?} against {measured_go}");
        assert_eq!(policy.choose(&situation, &[lane::Action::Continue, lane::Action::Switch(0)]).index, 0, "{left} left: she keeps the Core");
    }
}
