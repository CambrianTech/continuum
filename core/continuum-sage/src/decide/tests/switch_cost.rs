#![cfg(test)]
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

/// One mind of a round: prompt tokens still to prefill, then tokens to decode.
struct Working {
    urgency: Urgency,
    prefill: u64,
    at: u64,
    decode: u64,
    ready_since: Duration,
    worst: Duration,
    done: Option<Duration>,
}

impl Working {
    fn new(prefill: u64, decode: u64) -> Self {
        Self { urgency: Urgency::Want, prefill, at: 0, decode, ready_since: Duration::ZERO, worst: Duration::ZERO, done: None }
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
        core.begin();
        let mut slots = Vec::new();
        for (index, mind) in minds.iter().enumerate().filter(|(_, mind)| mind.done.is_none()) {
            let phase = if mind.prefill > 0 { Phase::Prefill { remaining: mind.prefill, at: mind.at } } else { Phase::Decode };
            let running = active == Some(index);
            core.offer(lane::Seen { phase, urgency: mind.urgency, deadline: mind.urgency.wait_bound(), waited: now - mind.ready_since, held: if running { held } else { Duration::ZERO }, ..seen(index as u8) }, running);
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
        let cap = lane::prefill_limit(core.situation(), &(next as u8)).map(u64::from).unwrap_or(BATCH);
        let switched = active != Some(next);
        if switched {
            (active, held) = (Some(next), Duration::ZERO);
            let took = Duration::from_micros(10);
            core.observe(Observation::SwitchedIn { mind: next as u8, took });
            now += took;
        }
        let mind = &mut minds[next];
        mind.worst = mind.worst.max(now - mind.ready_since);
        let prefilling = mind.prefill > 0;
        let (tokens, took) = if prefilling { (mind.prefill.min(cap), prefill.mul_f64(cap as f64 / BATCH as f64)) } else { (1, decode) };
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
    core.begin();
    for id in 0..64 {
        core.offer(lane::Seen { urgency: Urgency::Content, deadline: None, ..seen(id) }, false);
    }
    core.offer(lane::Seen { urgency: Urgency::Urgent, waited: Duration::from_secs(2), ..seen(64) }, false);
    let Closed::Decided(step) = core.decide(Duration::from_secs(2), 0) else { panic!("work waiting") };
    assert_eq!(step.action, lane::Action::Switch(64), "offered {} of 65", core.situation().ready.len());
}

// Warm prefill and decode prices on real lane observations, then keep a live
// decoder runnable throughout. The idle class must reach its first chunk.
#[test]
fn continuous_decode_leaves_measured_room_for_a_new_background_prompt() {
    let ms = Duration::from_millis;
    let mut work = [Working::new(4096, 6000), Working::new(4096, 20)];
    work[1].urgency = Urgency::Content;
    round(&mut work, ms(180), ms(30), ms(30000));
    assert!(work[0].decode > 0 && work[0].decode < 6000);
    assert!(work[0].worst < Urgency::act_bound(), "live gap {:?}", work[0].worst);
    assert!(work[1].at > 0, "prefill never started");
}
#[test]
fn expensive_background_prefill_shares_a_busy_lane() {
    let ms = Duration::from_millis;
    let mut work = [Working::new(4096, 6000), Working::new(4096, 20)];
    work[1].urgency = Urgency::Content;
    round(&mut work, ms(8428), ms(30), ms(90000));
    assert!(work[0].decode > 0 && work[0].decode < 6000);
    assert!(work[0].worst < Urgency::act_bound(), "live gap {:?}", work[0].worst);
    assert!(work[1].at > 0, "prefill never started");
}


#[test]
fn four_competing_decoders_leave_room_for_slow_background_prefill() {
    let ms = Duration::from_millis;
    let mut work = [Working::new(4096, 6000), Working::new(0,6000), Working::new(0,6000), Working::new(0,6000), Working::new(4096, 20)];
    work[4].urgency = Urgency::Content;
    round(&mut work, ms(8428), ms(30), ms(90000));
    for live in &work[..4] { assert!(live.decode > 0 && live.decode < 6000); }
    assert_eq!(work[4].prefill, 0);
}

// what this catches: finishing the prompt but never producing a single token
// with live residents on a single stream. Prompt sizes from the M5 02:03Z
// cohort. Simultaneous arrivals and continuous decode are synthetic stress.
#[test]
fn one_offs_decode_alongside_continuous_resident_work() {
    let mut work = vec![Working::new(4096, 40000), Working::new(0, 40000), Working::new(0, 40000), Working::new(0, 40000)];
    for rows in [862, 1137, 5980, 23] {
        let mut job = Working::new(rows, 10);
        job.urgency = Urgency::Content;
        work.push(job);
    }
    round(&mut work, Duration::from_millis(6282), Duration::from_millis(30), Duration::from_secs(300));
    assert!(work[..4].iter().all(|m| m.decode < 40000 && m.decode > 0));
    for m in &work[4..] {
        assert!(m.decode == 0, "remaining prompt {} decode {}", m.prefill, m.decode);
    }
}


// what this catches: a long background reply monopolizing a free lane
// while another background request still needs to read its prompt.
#[test]
fn background_peers_both_move_before_the_long_reply_ends() {
    let mut work = [Working::new(0, 40000), Working::new(862, 10)];
    for mind in &mut work { mind.urgency = Urgency::Content; }
    round(&mut work, Duration::from_millis(6282), Duration::from_millis(30), Duration::from_secs(90));
    assert!(work[0].decode > 0 && work[0].decode < 40000);
    assert_eq!(work[1].decode, 0);
}

// what this catches: M5 window 1391 paid a bind and a fixed prefill for a few rows
// even with room for a useful chunk. A short bound or a short tail still wins.
#[test]
fn a_prefill_visit_can_repay_its_fixed_cost_only_inside_live_room() {
    let ms = Duration::from_millis;
    let rows = |held, waited, remaining| {
        let live = lane::Mind { on_core: hers(ms(held)), ..mind(1, waited) };
        let prompt = lane::Mind {
            deadline: None, urgency: Urgency::Content,
            phase: lane::Phase::Prefill { remaining, at: 0 },
            switch_in: hers(ms(12)), overhead: hers(ms(18)), step: hers(ms(4)),
            ..mind(2, 2000)
        };
        lane::prefill_limit(&lane::Situation {
            running: Some(live), ready: vec![prompt],
            batch_width: 1, batch_tokens: 2048, background_owed: true,
        }, &2)
    };
    assert_eq!(rows(43, 0, 800), Some(7));
    assert_eq!(rows(43, 954, 800), Some(3));
    assert_eq!(rows(43, 966, 800), None);
    assert_eq!(rows(34, 0, 800), None);
    assert_eq!(rows(43, 0, 2), Some(2));
    assert_eq!(rows(95, 0, 800), Some(16));
}
