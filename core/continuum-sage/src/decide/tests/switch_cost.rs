use super::*;

// what this catches: a dream swapping at every token, or an urgent act waiting behind a cold copy price.
#[test]
fn a_dream_pays_for_another_dream_but_never_delays_an_urgent_act() {
    let ms = Duration::from_millis;
    let dream = |id| lane::Mind {
        urgency: Urgency::Content, deadline: None, switch_in: hers(ms(162)), on_core: hers(ms(32)), ..mind(id, 194)
    };
    let peers = lane::Situation { running: Some(dream(1)), ready: vec![dream(2)], batch_width: 1, batch_tokens: 2_048, background_owed: false };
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
        envelope::<Lane<u8>>(&lane::Situation { running: Some(running), ready: vec![waiter], batch_width: 1, batch_tokens: 2_048, background_owed: false })
    };
    assert_eq!(offers(24, 104, ms(80)), (Gate::Choose, vec![lane::Action::Continue]));
    assert!(offers(96, 176, ms(80)).1.contains(&lane::Action::Switch(0)));
    assert!(offers(24, 24, Duration::from_micros(10)).1.contains(&lane::Action::Switch(0)));
    assert_eq!(offers(24, 990, ms(80)).0, Gate::Forced(lane::Action::Switch(0)));
}

// what this catches: treating a deadline-free dream as a peer of a bounded act before the bound,
// or continuing the dream past the act's bound once her wait has covered the switch.
#[test]
fn a_want_dream_yields_to_a_want_act_before_and_at_the_bound() {
    let ms = Duration::from_millis;
    let offers = |waited| {
        let dream = lane::Mind {
            urgency: Urgency::Want, deadline: None, switch_in: hers(ms(80)), on_core: hers(ms(24)), ..mind(1, 0)
        };
        let act = lane::Mind {
            urgency: Urgency::Want, deadline: Some(ms(1000)), switch_in: hers(ms(80)), ..mind(2, waited)
        };
        envelope::<Lane<u8>>(&lane::Situation { running: Some(dream), ready: vec![act], batch_width: 1, batch_tokens: 2_048, background_owed: false })
    };
    assert_eq!(offers(104).0, Gate::Forced(lane::Action::Switch(0)));
    assert_eq!(offers(990).0, Gate::Forced(lane::Action::Switch(0)));
}

// A copy on the 5090 used most of the next wait before the first plain step.
// Replay d7fadec4ae424755, decisions 929 and 930, times rounded to microseconds.
#[test]
fn an_incoming_copy_cannot_pay_for_a_forced_return_before_the_bound() {
    for (served, price, waited) in [(61_000, 474_963, 519_358), (34_000, 469_160, 510_780)] {
        let running = lane::Mind { on_core: hers(Duration::from_micros(served)), step: hers(Duration::from_millis(31)), ..mind(1, 0) };
        let waiter = lane::Mind { switch_in: hers(Duration::from_micros(price)), waited: Duration::from_micros(waited), ..mind(2, 0) };
        let at = |peer| lane::Situation { running: Some(running), ready: vec![peer], batch_width: 1, batch_tokens: 2_048, background_owed: false };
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
    let at = |peer| lane::Situation { running: Some(running), ready: vec![peer], batch_width: 1, batch_tokens: 2_048, background_owed: false };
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
