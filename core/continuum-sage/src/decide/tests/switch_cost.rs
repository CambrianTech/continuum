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
    assert_eq!(offers(96, 176, ms(80)), (Gate::Choose, vec![lane::Action::Continue]), "one copy's worth of service does not earn the next");
    assert!(offers(600, 680, ms(80)).1.contains(&lane::Action::Switch(0)), "a visit worth its copy does");
    assert!(offers(24, 24, Duration::from_micros(10)).1.contains(&lane::Action::Switch(0)));
    assert_eq!(offers(24, 990, ms(80)).0, Gate::Forced(lane::Action::Switch(0)));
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
        envelope::<Lane<u8>>(&lane::Situation { running: Some(kimi), ready: vec![sahar], batch_width: 1, batch_tokens: 2_048, background_owed: false })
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
        let crowd = lane::Situation { running: Some(running), ready, batch_width: 1, batch_tokens: 2_048, background_owed: false };
        assert_eq!(envelope::<Lane<u8>>(&crowd).0, Gate::Forced(lane::Action::Switch(next)), "waits {waits:?}");
    }
}
