#![cfg(test)]
use super::*;

// 5090, 20:47Z: 382 two-row visits returned to an urgent stream.
// Adding enough background copy cost to lose one sample must not shorten a paid visit.
#[test]
fn a_waiting_call_does_not_cut_a_restore_short_at_the_sampling_boundary() {
    let ms = Duration::from_millis;
    let gate = |price, waited, held| {
        let active = Mind { on_core: hers(ms(held)), switch_in: hers(ms(200)), step: hers(ms(48)), ..mind(1, 0) };
        let peer = Mind { urgency: Urgency::Urgent, switch_in: hers(ms(120)), step: hers(ms(24)), ..mind(2, waited) };
        let background = |id| Mind { urgency: Urgency::Content, deadline: None, switch_in: hers(ms(price)), step: hers(ms(24)), ..mind(id, 100) };
        let s = lane::Situation { running: Some(active), ready: vec![peer, background(3), background(4)], batch_width: 1, batch_tokens: 2_048, background_owed: false };
        envelope::<Lane<u8>>(&s).0
    };
    for price in [219, 220, 221, 235, 280] {
        assert_eq!(gate(price, 400, 96), Gate::Forced(lane::Action::Continue), "switch {price}");
        assert_ne!(gate(price, 40, 96), Gate::Forced(lane::Action::Continue));
        assert_eq!(gate(price, 980, 96), Gate::Forced(lane::Action::Switch(0)));
        assert_ne!(gate(price, 500, 200), Gate::Forced(lane::Action::Continue));
    }
}

// what this catches: a late peer displacing expensive decode before its measured share, or a new call being blocked.
#[test]
fn expensive_decode_gets_service_even_with_a_late_peer_but_yields_to_a_call() {
    let ms = Duration::from_millis;
    let active = Mind { on_core: hers(ms(26)), switch_in: hers(ms(300)), ..mind(1, 0) };
    let peer = Mind { switch_in: hers(ms(750)), ..mind(2, 2_000) };
    let mut s = lane::Situation { running: Some(active), ready: vec![peer], batch_width: 1, batch_tokens: 2_048, background_owed: false };
    let decision = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(decision(&s), Gate::Forced(lane::Action::Continue));
    s.ready[0].urgency = Urgency::Urgent;
    assert_eq!(decision(&s), Gate::Forced(lane::Action::Switch(0)));
    s.ready[0].urgency = Urgency::Want;
    s.batch_width = 2;
    assert!(matches!(decision(&s), Gate::Forced(lane::Action::Batch(_))));
    s.batch_width = 1;
    s.ready[0].waited = ms(2_200);
    active_decoder(&mut s).on_core = hers(ms(300));
    assert_eq!(decision(&s), Gate::Forced(lane::Action::Switch(0)));
    // Four bounded decoders fit alone. A competing background decoder
    // makes five visits and a 200 ms share of the shortest deadline.
    active_decoder(&mut s).switch_in = hers(ms(220));
    s.ready = (2..=4).map(|id| Mind { switch_in: hers(ms(220)), ..mind(id, 1_100) }).collect();
    s.ready.push(Mind { urgency: Urgency::Content, deadline: None, switch_in: hers(ms(120)), ..mind(5, 100) });
    active_decoder(&mut s).on_core = hers(ms(199));
    assert_eq!(decision(&s), Gate::Forced(lane::Action::Continue));
    active_decoder(&mut s).on_core = hers(ms(200));
    assert_eq!(decision(&s), Gate::Forced(lane::Action::Switch(0)));
}

// what this catches: the first decode locking out an urgent return beyond one step or preventing a wider batch.
#[test]
fn second_decode_protects_only_one_single_stream_step_before_an_urgent_return() {
    let mut situation = lane::Situation {
        running: Some(lane::Mind { visit: lane::DecodeVisit::SecondDue, ..mind(1, 0) }),
        ready: vec![lane::Mind { urgency: Urgency::Urgent, ..mind(2, 1_100) }],
        batch_width: 1,
        batch_tokens: 2_048,
        background_owed: false,
    };
    let gate = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(gate(&situation), Gate::Forced(lane::Action::Continue));
    situation.batch_width = 2;
    assert!(matches!(gate(&situation), Gate::Forced(lane::Action::Batch(_))));
    situation.batch_width = 1;
    situation.running = Some(mind(1, 0));
    assert_eq!(gate(&situation), Gate::Forced(lane::Action::Switch(0)));
}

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

/// One mind of a round: prompt tokens still to prefill, then tokens to decode.
struct Working {
    prefill: u64,
    at: u64,
    decode: u64,
    ready_since: Duration,
    worst: Duration,
    done: Option<Duration>,
}

impl Working {
    fn new(prefill: u64, decode: u64) -> Self {
        Self { prefill, at: 0, decode, ready_since: Duration::ZERO, worst: Duration::ZERO, done: None }
    }
}

/// The serving lane on one Core whose switch is a pointer (10 us), a prefill step `prefill` and a decoded token
/// `decode`, until every mind is done or `most` has passed.
fn round(minds: &mut [Working], prefill: Duration, decode: Duration, most: Duration) {
    use crate::decide::cases::{lane_core::{Closed, LaneCore}, lane_history::Observation};
    const BATCH: u64 = 2_048;
    let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
    let mut core = LaneCore::new(crate::decide::Decider::new(policy, lane::DECISIONS));
    core.batch_carries(std::num::NonZeroU32::new(BATCH as u32).expect("a batch"));
    let (mut now, mut active, mut held) = (Duration::ZERO, None, Duration::ZERO);
    while now < most && minds.iter().any(|mind| mind.done.is_none()) {
        core.begin(active.map(|index| index as u8));
        let mut slots = Vec::new();
        for (index, mind) in minds.iter().enumerate().filter(|(_, mind)| mind.done.is_none()) {
            let phase = if mind.prefill > 0 { Phase::Prefill { remaining: mind.prefill, at: mind.at } } else { Phase::Decode };
            let running = active == Some(index);
            core.offer(lane::Seen { phase, waited: now - mind.ready_since, held: if running { held } else { Duration::ZERO }, ..seen(index as u8) }, running);
            if !running { slots.push(index); }
        }
        let next = match core.decide(now, 0) {
            Closed::Decided(step) => match step.action {
                lane::Action::Switch(slot) => slots[slot],
                lane::Action::Continue => active.expect("one was running"),
                other => panic!("one stream, work waiting: {other:?}"),
            },
            Closed::Undecided => panic!("undecided"),
        };
        let switched = active != Some(next);
        if switched {
            let from = active.map(|index| index as u8);
            (active, held) = (Some(next), Duration::ZERO);
            let took = Duration::from_micros(10);
            core.observe(Observation::SwitchedIn { from, mind: next as u8, took });
            now += took;
        }
        let mind = &mut minds[next];
        mind.worst = mind.worst.max(now - mind.ready_since);
        let prefilling = mind.prefill > 0;
        let (tokens, took) = if prefilling { (mind.prefill.min(BATCH), prefill) } else { (1, decode) };
        core.observe(Observation::Stepped { mind: next as u8, took, tokens, at: mind.at, prefill: prefilling, switched });
        (now, held, mind.at) = (now + took, held + took, mind.at + tokens);
        if prefilling { mind.prefill -= tokens } else { mind.decode -= 1 }
        mind.ready_since = now;
        if mind.prefill == 0 && mind.decode == 0 {
            mind.done = Some(now);
            core.observe(Observation::TurnEnded { mind: next as u8, decoded: 1 });
            active = None;
        }
    }
}

// what this catches: a reply getting one token a round beside minds re-reading their contexts. The M5 on 2050a10ab5,
// 2026-12-17 14:30Z: three cold prefills at ~6.5 s a step and one mind decoding at ~40 ms, one token every ~20 s. Each
// mind's visit is an equal part of the round, and the re-readers are not starved for it.
#[test]
fn a_reply_takes_an_equal_part_of_a_round_of_long_steps() {
    let (step, token) = (Duration::from_millis(6_500), Duration::from_millis(40));
    let mut minds = [Working::new(140_000, 1), Working::new(214_000, 1), Working::new(400_000, 1), Working::new(0, 400)];
    round(&mut minds, step, token, Duration::from_secs(4_000));
    let reply = minds[3].done;
    let worst = minds.iter().map(|mind| mind.worst).max();
    // her 16 s of Core are three visits of a step, and one more visit first measures her token: four rounds of four
    assert!(reply.is_some_and(|done| done <= step * 4 * 4), "her part of every round: {reply:?}");
    // each of the three others takes two steps in its first visit, the second to price a switch, and one ever after
    assert!(worst.is_some_and(|worst| worst <= step * 2 * 3 + token), "no one waits longer than the others' visits: {worst:?}");
    // alone, the re-readers take 69 + 105 + 196 steps: her reply costs them what it took of the Core, no more
    let all = minds.iter().filter_map(|mind| mind.done).max();
    assert!(all.is_some_and(|all| all <= step * (69 + 105 + 196) + token * 410), "the reply's own time: {all:?}");
}

#[test]
fn an_overdue_mind_after_a_full_mask_still_goes_first() {
    use crate::decide::cases::lane_core::{Closed, LaneCore};
    let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
    let mut core = LaneCore::new(crate::decide::Decider::new(policy, lane::DECISIONS));
    core.begin(None);
    for id in 0..64 {
        core.offer(lane::Seen { urgency: Urgency::Content, deadline: None, ..seen(id) }, false);
    }
    core.offer(lane::Seen { urgency: Urgency::Urgent, waited: Duration::from_secs(2), ..seen(64) }, false);
    let Closed::Decided(step) = core.decide(Duration::from_secs(2), 0) else { panic!("work waiting") };
    assert_eq!(step.action, lane::Action::Switch(64), "offered {} of 65", core.situation().ready.len());
}

#[test]
fn an_expensive_last_waiter_does_not_price_the_visit_ahead_of_it() {
    let ms = Duration::from_millis;
    let active = Mind { switch_in: hers(ms(138)), on_core: hers(ms(26)), ..mind(1, 0) };
    let call = Mind { urgency: Urgency::Urgent, switch_in: hers(ms(130)), ..mind(2, 550) };
    let tail = Mind { switch_in: hers(ms(470)), ..mind(3, 0) };
    let mut s = lane::Situation { running: Some(active), ready: vec![call, tail], batch_width: 1, batch_tokens: 2_048, background_owed: false };
    // The call has 320 ms of slack. The tail has 530 less the call's 156.
    assert_eq!(lane::room(&s, Some(&1)), Some(ms(320)));
    assert_eq!(envelope::<Lane<u8>>(&s).0, Gate::Forced(lane::Action::Continue));
    // Vary the last bind across a one-second round, holding the queue fixed.
    for cost in [653, 654, 655] {
        s.ready[1].switch_in = hers(ms(cost));
        assert_eq!(envelope::<Lane<u8>>(&s).0, Gate::Forced(lane::Action::Continue));
    }
    s.ready[1].switch_in = hers(ms(470));
    s.ready.swap(0, 1);
    assert_eq!(lane::room(&s, Some(&1)), Some(ms(320)));
    s.ready[1].waited = ms(840);
    assert_eq!(envelope::<Lane<u8>>(&s).0, Gate::Forced(lane::Action::Switch(1)));
}

// The 5090 camera trace, decisions 143–163. Accrued credit bought 42,623 rows
// without a break, while two urgent turns were already past their bounds.
#[test]
fn an_earned_background_prefill_yields_between_batches() {
    let mut background = Mind {
        urgency: Urgency::Content,
        deadline: None,
        phase: Phase::Prefill { remaining: 56_525, at: 2_048 },
        step: hers(Duration::from_nanos(199_887)),
        switch_in: hers(Duration::from_millis(94)),
        on_core: hers(Duration::from_millis(437)),
        ..mind(1, 0)
    };
    let call = Mind { urgency: Urgency::Urgent, ..mind(2, 7_509) };
    let mut s = lane::Situation { running: Some(background), ready: vec![call], batch_width: 1, batch_tokens: 2_048, background_owed: true };
    let choice = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(choice(&s), Gate::Forced(lane::Action::Switch(0)));
    s.ready[0].waited = Duration::from_millis(700);
    assert_eq!(choice(&s), Gate::Forced(lane::Action::Switch(0)), "a whole 409 ms chunk cannot fit");
    s.ready[0].waited = Duration::ZERO;
    assert_eq!(choice(&s), Gate::Forced(lane::Action::Continue), "keep a warm prefill when there is room");
    background.waited = Duration::from_secs(8);
    s.running = Some(call);
    s.ready[0] = background;
    assert_eq!(choice(&s), Gate::Forced(lane::Action::Switch(0)), "the class still gets its paid step");
}

// Segment 8674, decisions 57579-57585. A second queued decoder made the
// complete queue too expensive, but the active head and both returns fit.
#[test]
fn only_the_current_background_visit_spends_return_room() {
    let ms = Duration::from_millis;
    let background = Mind {
        urgency: Urgency::Content, deadline: None, switch_in: hers(ms(303)),
        step: hers(ms(28)), on_core: hers(ms(187)), ..mind(3, 0)
    };
    let first = Mind { switch_in: hers(ms(156)), ..mind(1, 850) };
    let second = Mind { switch_in: hers(ms(123)), step: hers(ms(31)), ..mind(2, 511) };
    let mut s = lane::Situation {
        running: Some(background), ready: vec![first, second],
        batch_width: 1, batch_tokens: 2_048, background_owed: true,
    };
    let gate = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)));
    for price in [1, 303, 900] {
        s.ready.truncate(2);
        s.ready.push(Mind { mind: 4, switch_in: hers(ms(price)), ..background });
        assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)));
        s.ready.swap(0, 2);
        assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(2)));
        s.ready.swap(0, 2);
    }
    s.ready[0].waited = ms(100);
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Continue), "spend credit while both returns fit");
    s.ready[0].waited = ms(850);
    active_decoder(&mut s).visit = lane::DecodeVisit::SecondDue;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Continue), "keep the promised sample");
}

// With 360 ms of slack, 303 + 28 + 26 would fit but 303 + 56 + 26 cannot.
// The next bounded peer must go first until the background head is due.
#[test]
fn a_single_stream_prices_both_promised_steps_before_leaving() {
    let ms = Duration::from_millis;
    let active = Mind { on_core: hers(ms(220)), switch_in: hers(ms(120)), ..mind(1, 0) };
    let peer = Mind { switch_in: hers(ms(140)), ..mind(2, 500) };
    let background = Mind {
        urgency: Urgency::Content, deadline: None, switch_in: hers(ms(303)),
        step: hers(ms(28)), ..mind(3, 300)
    };
    let mut s = lane::Situation {
        running: Some(active), ready: vec![peer, background],
        batch_width: 1, batch_tokens: 2_048, background_owed: true,
    };
    let gate = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)));
    s.batch_width = 2;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)));
    s.batch_width = 1;
    s.ready[1].waited = ms(2_000);
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)), "age cannot erase a known return cost");
    s.ready[1].switch_unpriced = true;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "an unknown price must eventually be measured");
    s.ready[1].switch_unpriced = false;
    s.ready[0].waited = ms(0);
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "renewed peer leaves room for the visit");
}

#[test]
fn the_previous_owner_prices_a_restore_even_when_not_offered_and_is_forgotten_on_departure() {
    use crate::decide::cases::{lane_core::LaneCore, lane_history::Observation};
    let policy = lane::algorithms::<u8>().expect("lane policies").create(lane::SERVING).expect("serving lane");
    let mut core = LaneCore::new(crate::decide::Decider::new(policy, lane::DECISIONS));
    let ms = Duration::from_millis;
    for mind in [1, 2] {
        core.observe(Observation::SwitchedIn { from: None, mind, took: ms(20) });
    }
    for _ in 0..4 {
        for (source, price) in [(1, 126), (2, 247)] {
            core.observe(Observation::SwitchedIn { from: Some(source), mind: 3, took: ms(price) });
        }
    }
    let price = |core: &mut LaneCore<u8>, owner| {
        core.begin(owner);
        core.offer(seen(3), false);
        core.situation().ready[0].switch_in.value()
    };
    assert_eq!(price(&mut core, Some(1)), ms(126));
    assert_eq!(price(&mut core, Some(2)), ms(247));
    let pooled = price(&mut core, None);
    assert!(ms(126) < pooled && pooled < ms(247));
    assert_eq!(price(&mut core, Some(3)), pooled);
    core.observe(Observation::Left { mind: 1 });
    core.observe(Observation::SwitchedIn { from: None, mind: 1, took: ms(20) });
    assert_eq!(price(&mut core, Some(1)), pooled);
    assert_eq!(price(&mut core, Some(2)), ms(247));
}

// what this catches: admitting a paid 300ms copy for two 28ms steps
// even though refreshing one peer first leaves room to repay that copy.
#[test]
fn a_paid_decoder_uses_a_viable_return_window_without_waiting_forever() {
    let ms = Duration::from_millis;
    let active = Mind { on_core: hers(ms(220)), switch_in: hers(ms(120)), ..mind(1, 0) };
    let peer = Mind { switch_in: hers(ms(100)), ..mind(2, 400) };
    let paid = Mind {
        urgency: Urgency::Content, deadline: None, switch_in: hers(ms(300)),
        step: hers(ms(28)), ..mind(3, 3000)
    };
    let mut s = lane::Situation {
        running: Some(active), ready: vec![peer, paid],
        batch_width: 1, batch_tokens: 2_048, background_owed: true,
    };
    let gate = |s: &lane::Situation<u8>| envelope::<Lane<u8>>(s).0;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)), "make room before restoring");
    s.running = Some(Mind { on_core: hers(ms(100)), waited: Duration::ZERO, ..peer });
    s.ready[0] = Mind { waited: ms(200), ..active };
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "now the visit can repay its copy");
    s.running = Some(active);
    s.ready[0] = peer;
    let switches = ms(300 + 120);
    let price = switches + lane::visit(std::num::NonZeroU32::new(2).expect("two peers"), switches, Urgency::act_bound());
    let limit = price * 3 + ms(1_000);
    s.ready[1].waited = limit - Duration::from_nanos(1);
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(0)), "last chance to refresh the peer");
    s.ready[1].waited = limit;
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "a full share of debt ends the deferral");
    s.ready[1] = paid;
    s.ready[0].phase = Phase::Prefill { remaining: 1, at: 0 };
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "prefill cannot be priced as decode");
    s.ready[0] = peer;
    s.ready[1].overhead = hers(Duration::MAX / 6);
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "an unrepresentable limit cannot defer");
    s.ready[1] = Mind { switch_in: hers(ms(1)), ..paid };
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "a pointer switch needs no renewal");
    s.ready[1] = paid;
    s.ready.push(Mind { switch_in: hers(ms(160)), ..mind(4, 10) });
    assert_eq!(gate(&s), Gate::Forced(lane::Action::Switch(1)), "do not chase an impossible window");
}
