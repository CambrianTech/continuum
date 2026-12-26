#![cfg(test)]
    use super::*;

    /// The ledger is a process global, and a close resets every counter: the tests that close
    /// it hold this so one's close cannot empty the window another is asserting on.
    static LEDGER_CLOSES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn h(resident: u64, lanes: u64, acts: u64, writes: u64) -> CitizenHealth {
        CitizenHealth { window_secs: 3600, resident, lanes, lanes_now: lanes, lanes_sustained: lanes, directed_wait_p50_ms: 0, directed_wait_p90_ms: 0, directed_waits: 0, served_window: 66_000, acts, writes, lanes_granted: acts, learning: LearningHour::default(), review_queue: None, stops: StopCounts::default(), lane_starved: 0, generations: 0, generations_dropped: 0, knee: None, prompt_cached_tokens: 0, prompt_prefill_tokens: 0, moves_opportunity: 0, moves_failure: 0, oldest_dormant_turn_age_ms: None, held_for: None, engine: EngineHour { seen: EngineSeen::default(), missing: None } }
    }

    // what this catches (card 10bba591): the line carries the grid's half — moves by
    // cause, and the oldest dormant turn when anyone is dormant (never a "0 min ago" for
    // nobody) — and the move ledger is a window like the rest.
    #[test]
    fn the_line_carries_the_moves_and_the_oldest_dormant_turn() {
        let _closes = LEDGER_CLOSES.lock();
        let x = h(4, 2, 10, 2);
        let l = line(&x, &verdict(&x));
        assert!(l.contains("moves: 0 on opportunity / 0 on failure"), "{l}");
        assert!(!l.contains("oldest dormant"), "nobody dormant: the line does not invent an age: {l}");
        let moved = CitizenHealth { moves_opportunity: 2, moves_failure: 1, oldest_dormant_turn_age_ms: Some(23 * 60_000 + 5_000), ..x };
        let l = line(&moved, &verdict(&moved));
        assert!(l.contains("moves: 2 on opportunity / 1 on failure · oldest dormant turn 23 min ago"), "{l}");
        note_move(true);
        note_move(false);
        note_move(false);
        let (o, f) = { let c = hour(Read::Close); (c.moves_opportunity, c.moves_failure) };
        assert!(o >= 1 && f >= 2);
        assert_eq!({ let c = hour(Read::Close); (c.moves_opportunity, c.moves_failure) }, (0, 0), "a window, not a lifetime");
    }

    // what this catches: the four shapes of 2026-09-14 named by the rule — 16 on 3 is
    // STARVED before it is anything else; acts without writes is READING; a roster
    // with no acts is IDLE; and a roster on enough lanes that writes is HEALTHY.
    #[test]
    fn the_verdict_names_the_afternoons_shapes() {
        assert_eq!(verdict(&CitizenHealth { lane_starved: 40, ..h(16, 3, 39, 4) }), Verdict::Starved { resident: 16, lanes: 3 });
        // ONE SLOT IS NOT STARVATION (Joel, 2026-11-22: "Remember we're one slot"): the M5's hour at
        // 07:17Z, 4 minds on 1 slot, 78 acts, 0 turns that never reached the model, 6 writes, read
        // "STARVED" under the old minds-per-lane ratio. Measured, it is healthy.
        assert_eq!(verdict(&h(4, 1, 78, 6)), Verdict::Healthy);
        assert_eq!(verdict(&CitizenHealth { lane_starved: 78, ..h(4, 1, 78, 6) }), Verdict::Healthy, "as many never-reached turns as acts is not yet starved");
        // 16 on 6 with more never-reached turns than acts is STARVED; the shapes below stand on 8
        // lanes with no never-reached turns.
        assert_eq!(verdict(&CitizenHealth { lane_starved: 40, ..h(16, 6, 39, 0) }), Verdict::Starved { resident: 16, lanes: 6 });
        assert_eq!(verdict(&h(16, 8, 39, 0)), Verdict::Reading { acts: 39 });
        assert_eq!(
            verdict(&h(16, 8, 0, 0)),
            Verdict::Idle { resident: 16 }
        );
        // NO ACTS IS NOT NO WORK (the M5 2026-12-22 23:21Z hour: 4 residents, 72 landed of 74 generations, 0 acts, read
        // "IDLE: no acts observed"). Each case below has 0 acts; the engine's evidence is the run's account's.
        let seen = |seen: EngineSeen| EngineHour { seen, missing: None };
        let answered = CitizenHealth { generations: 74, engine: seen(EngineSeen { minds_served: 3, ..EngineSeen::default() }), ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&answered), Verdict::Generating { resident: 4, generations: 74, minds_served: 3 });
        let l = line(&answered, &verdict(&answered));
        assert!(l.contains("the account saw 3 minds with a turn (roster now 4)"), "the served count is the account's, never inferred from generations: {l}");
        assert!(!l.contains("partial"), "{l}");
        // The account's count is labelled as observed, apart from the roster: after a membership change it may exceed it.
        let churned = CitizenHealth { engine: seen(EngineSeen { minds_served: 6, ..EngineSeen::default() }), ..answered.clone() };
        assert!(line(&churned, &verdict(&churned)).contains("saw 6 minds with a turn (roster now 4)"));
        // A long prefill with no completion yet: work, not idleness.
        let prefilling = CitizenHealth { engine: seen(EngineSeen { running_at_end: 1, serving_ms: 1_800_000, ..EngineSeen::default() }), ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&prefilling), Verdict::Working { resident: 4, running: 1, serving_ms: 1_800_000 });
        // Training only: learning on the engine, which review moving is not.
        let trained = CitizenHealth { engine: seen(EngineSeen { learn_ms: 600_000, ..EngineSeen::default() }), ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&trained), Verdict::Learning { resident: 4, learn_ms: 600_000 });
        let reviewed = CitizenHealth { learning: LearningHour { boundaries_processed: 2, ..LearningHour::default() }, ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&reviewed), Verdict::Reviewing { resident: 4, boundaries: 2, submissions: 0 });
        // Missing evidence is never a measured idle: no engine, or an account that misses part of the window.
        let unserved = CitizenHealth { engine: EngineHour { seen: EngineSeen::default(), missing: Some(Unobserved::NoEngine) }, ..h(4, 0, 0, 0) };
        assert_eq!(verdict(&unserved), Verdict::Unobserved { resident: 4, missing: Unobserved::NoEngine });
        let partial = CitizenHealth { engine: EngineHour { seen: EngineSeen::default(), missing: Some(Unobserved::Gaps(2)) }, ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&partial), Verdict::Unobserved { resident: 4, missing: Unobserved::Gaps(2) });
        assert!(line(&partial, &verdict(&partial)).contains("not a measured idle"));
        // ...but what a partial window did see still counts.
        let partial_served = CitizenHealth { generations: 5, ..partial.clone() };
        assert_eq!(verdict(&partial_served), Verdict::Generating { resident: 4, generations: 5, minds_served: 0 });
        let l = line(&partial_served, &verdict(&partial_served));
        assert!(l.contains("saw 0 minds with a turn (roster now 4) (the account misses 2 parts of the window: these counts are partial)"), "{l}");
        // Durations in milliseconds: a 600 ms lesson is not "0s".
        let short = CitizenHealth { engine: seen(EngineSeen { learn_ms: 600, ..EngineSeen::default() }), ..h(4, 1, 0, 0) };
        assert!(line(&short, &verdict(&short)).contains("600 ms of Core time on learning"));
        assert!(line(&prefilling, &verdict(&prefilling)).contains("1800000 ms of Core time serving"));
        // Every turn waited and none reached the model: STARVED, which IDLE used to hide.
        let waited = CitizenHealth { lane_starved: 9, ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&waited), Verdict::Starved { resident: 4, lanes: 1 });
        // Every generation reaped in flight: DROPPING, which IDLE used to hide.
        let reaped = CitizenHealth { generations: 6, generations_dropped: 6, ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&reaped), Verdict::Dropping { dropped: 6, generations: 6 });
        // Progress beside starvation: a few waiting turns against an hour of answers is not starved; more waiting turns
        // than answers is.
        let busy = CitizenHealth { generations: 74, lane_starved: 3, ..answered.clone() };
        assert_eq!(verdict(&busy), Verdict::Generating { resident: 4, generations: 74, minds_served: 3 });
        let behind = CitizenHealth { generations: 5, lane_starved: 9, ..h(4, 1, 0, 0) };
        assert_eq!(verdict(&behind), Verdict::Starved { resident: 4, lanes: 1 });
        assert!(line(&behind, &verdict(&behind)).contains("9 turns never reached the model against 5 that did (5 generations, 0 acts)"));
        assert_eq!(verdict(&h(16, 8, 39, 4)), Verdict::Healthy);
        // The first receipt the core ever posted (00:01Z 2026-09-15): 16 residents,
        // 6 lanes, 37 acts, 2 writes — it said "healthy". It is SLOW (on 8 lanes; on 6 it
        // is starved first).
        assert_eq!(verdict(&h(16, 8, 37, 2)), Verdict::Slow { writes: 2, resident: 16 });
        assert_eq!(verdict(&h(4, 2, 10, 1)), Verdict::Healthy, "one write per four minds is the floor, inclusive");
        // 2026-09-16 06:5xZ, the first hour under the decode knee: "STARVED: 16 minds on
        // 5 lanes — the planner owes lanes" while the planner was holding lanes AT the
        // knee on purpose. Lanes at the knee are not owed; seats or decode are.
        let at_knee = CitizenHealth { knee: Some(5), lane_starved: 71, ..h(16, 5, 70, 4) };
        assert_eq!(verdict(&at_knee), Verdict::AtKnee { resident: 16, lanes: 5, knee: 5 });
        assert!(line(&at_knee, &verdict(&at_knee)).contains("never more lanes"));
        let below_knee = CitizenHealth { knee: Some(8), lane_starved: 71, ..h(16, 5, 70, 4) };
        assert_eq!(verdict(&below_knee), Verdict::Starved { resident: 16, lanes: 5 }, "below the knee, starved turns are still owed");
        assert_eq!(verdict(&h(0, 0, 0, 0)), Verdict::Empty { lanes: 0, lanes_granted: 0 }, "an empty node is EMPTY, never 'healthy'");
    }

    // what this catches (card ebce2ba0): a dropped generation reaches the hour line as its
    // OWN number and its own verdict. The M5 2026-09-20 threw away 18 of 50 generations —
    // six at ~165.9 s, four at ~412.2 s, two at ~485.2 s (all of those abandoned at the
    // serving gate before dispatch) and five at 1,207–1,492 s with the model still
    // producing — and the hour line said "READING: n acts, no writes", which points a
    // reader at the citizens. A regression that folds `dropped` into any other counter, or
    // lets READING outrank it, puts the blame back on the minds.
    #[test]
    fn a_dropped_generation_is_counted_rendered_and_outranks_the_reading_verdict() {
        let _closes = LEDGER_CLOSES.lock();
        let _ = hour(Read::Close); // start this assertion from a known floor
        note_generation_outcome(false);
        note_generation_outcome(true);
        note_generation_outcome(true);
        let (generations, dropped) = { let c = hour(Read::Close); (c.generations, c.generations_dropped) };
        // `>=`, not `==`: the ledger is a process global and a sibling test may be
        // generating into it. An UNDER-count is the only thing this can miss, and that is
        // the failure worth catching.
        assert!(generations >= 3 && dropped >= 2, "the ledger counts both halves: {generations}/{dropped}");

        // The rate, derived on read and never stored. An hour that ran nothing did not
        // lose 0% of it.
        let clean = CitizenHealth { generations: 50, generations_dropped: 0, ..h(4, 2, 10, 2) };
        assert_eq!(dropped_pct(&clean), Some(0));
        assert_eq!(dropped_pct(&h(4, 2, 10, 2)), None, "an unmeasured hour is not a clean one");
        assert!(line(&clean, &verdict(&clean)).contains("dropped 0 of 50 (0%)"));
        assert!(line(&h(4, 2, 10, 2), &verdict(&h(4, 2, 10, 2))).contains("dropped n/a"));

        // A night that lost more than it delivered: 30 of 50 thrown away.
        let m5 = CitizenHealth { generations: 50, generations_dropped: 30, ..h(4, 2, 13, 0) };
        assert_eq!(dropped_pct(&m5), Some(60));
        assert_eq!(
            verdict(&m5),
            Verdict::Dropping { dropped: 30, generations: 50 },
            "more thrown away than delivered is a PIPE fault; it must not render as READING"
        );
        let l = line(&m5, &verdict(&m5));
        assert!(l.contains("dropped 30 of 50 (60%)"), "{l}");
        assert!(l.contains("DROPPING"), "{l}");
        assert!(!l.contains("READING"), "{l}");
        // Fewer drops than deliveries leave the minds' own verdict standing (Cormac on #5713: two
        // drops in a busy hour must not hide "Reading, 0 writes"); more lost than delivered is a
        // pipe fault.
        let occasional = CitizenHealth { generations: 50, generations_dropped: 2, ..h(4, 2, 13, 0) };
        assert_eq!(verdict(&occasional), Verdict::Reading { acts: 13 }, "a few drops do not hide the minds' verdict");
        let lossy = CitizenHealth { generations: 50, generations_dropped: 26, ..h(4, 2, 13, 0) };
        assert_eq!(verdict(&lossy), Verdict::Dropping { dropped: 26, generations: 50 }, "more lost than delivered is the pipe");
        let healthy = CitizenHealth { generations: 50, generations_dropped: 2, ..h(4, 2, 13, 4) };
        assert_eq!(verdict(&healthy), Verdict::Healthy);
    }

    // what this catches: the line carries every number and ends with the verdict, so a
    // reader of the org room acts without a probe query.
    #[test]
    fn the_line_carries_the_numbers_and_ends_with_the_verdict() {
        let x = CitizenHealth { lane_starved: 40, ..h(16, 3, 39, 4) };
        let l = line(&x, &verdict(&x));
        for needle in ["resident 16", "lanes 3", "acts 39", "writes 4", "cut-think 0", "lane-starved 40", "STARVED"] {
            assert!(l.contains(needle), "{needle} missing from {l}");
        }
        assert!(!l.contains("directed wait"), "no directed call waited: the line does not invent a zero wait");
        // The reserve's guarantee in its own unit, when a directed call did wait.
        let waited = CitizenHealth { directed_wait_p50_ms: 4_200, directed_wait_p90_ms: 61_000, directed_waits: 3, ..x.clone() };
        let l = line(&waited, &verdict(&waited));
        assert!(l.contains("directed wait p50 4s / p90 61s (3 calls)"), "{l}");
        // The prompt cache's receipt (card c119ace7): an unmeasured hour says nothing,
        // a measured one says the fraction of every prompt the lanes did not re-read.
        assert!(!l.contains("prefix reuse"), "no lane reported timings: the line does not invent a 0% reuse");
        let warm = CitizenHealth { prompt_cached_tokens: 228_000, prompt_prefill_tokens: 92_000, ..x.clone() };
        assert_eq!(prefix_reuse_pct(&warm), Some(71));
        let l = line(&warm, &verdict(&warm));
        assert!(l.contains("prefix reuse 71% (228k cached / 92k prefilled)"), "{l}");
    }

    // what this catches: the hour line folding waiting into working, and a merge
    // collapsing the ways an hour fails into one number. M5, 2026-09-20 ~21:55Z (build
    // 0047d521b, 4 residents on 2 lanes at 67,072): the line read "8 acts, 0 writes"
    // while two of those turns were `persona.act.pace` rows with `model_ms=0` and
    // `residue_ms` equal to the whole act — 365,000 and 1,500,001 — i.e. a mind who
    // waited 6 minutes and one who waited 25, both at `lanes_available=0`. A turn that
    // never got a lane (lane-starved), the ways a generation that got one stopped
    // (landed, ended in its think, cut in its answer, cut in its think, at its think
    // budget), and the acts are different failures with different owners. Separate terms,
    // in order, never summed; a cut inside thinking is never read as landed (Aris, the M5
    // 2026-10-30: three such cuts read "think-only 0").
    #[test]
    fn the_line_says_acts_lane_starved_and_every_stop_as_separate_terms() {
        let stops = StopCounts { landed: 3, empty: 1, think_ended: 1, cut_answer: 1, cut_think: 3, think_budget: 1 };
        let m5 = CitizenHealth { acts: 6, lane_starved: 2, stops, ..h(4, 2, 6, 0) };
        let l = line(&m5, &verdict(&m5));
        for needle in [
            "acts 6", "lane-starved 2", "landed 3", "empty 1", "think-ended 1", "cut-answer 1", "cut-think 3",
            "think-budget 1", "writes 0",
        ] {
            assert!(l.contains(needle), "{needle} missing from {l}");
        }
        // Read left to right: work, the waits, then how each generation stopped.
        let at = |n: &str| l.find(n).unwrap_or_else(|| panic!("{n} missing from {l}"));
        assert!(
            at("acts 6") < at("lane-starved 2") && at("lane-starved 2") < at("landed 3"),
            "the terms keep their order: {l}"
        );
        // Never one number standing for several.
        assert!(!l.contains("acts 8"), "the waits are not folded into the acts: {l}");
        assert!(!l.contains("landed 7"), "the cuts are not folded into landed: {l}");
    }

    // what this catches: the ledger is a window — a tick reads AND resets, so the next
    // hour starts from zero rather than accumulating the day.
    #[test]
    fn the_tick_reads_a_window_not_a_lifetime() {
        let _closes = LEDGER_CLOSES.lock();
        note_act(true);
        note_act(false);
        note_lane_granted();
        note_submission_staged();
        note_stop(Stop::CutThink);
        let closed = hour(Read::Close);
        assert!(closed.acts >= 2 && closed.writes >= 1 && closed.lanes_granted >= 1 && closed.learning.submissions_staged >= 1);
        // what this catches (the M5, 2026-10-30): a cut inside thinking is on the hour's
        // ledger as a cut, and the stops reset with the rest of the window.
        assert!(closed.stops.cut_think >= 1, "a cut think is on the hour's ledger");
        assert_eq!(hour(Read::Close).acts, 0);
        // A lane-starved wait is on the hour's ledger, and a close resets it. (The hour's prefix reuse is the run's
        // account over the window, tested there: continuum-vitals account.)
        note_lane_starved();
        let window = hour(Read::Close);
        assert!(window.lane_starved >= 1, "a lane-starved wait is on the hour's ledger");
        let next = hour(Read::Close);
        assert_eq!(next.lane_starved, 0, "the tick reset its window");
    }

    // what this catches: a dormant mind that never gets a turn while every seat is taken
    // (card ef25bf6c, 533 minutes on the IntelMac), and a rotation that evicts a working
    // mind or one just seated. Only a quiet resident with a full window of tenure yields,
    // the least served first; nobody yields when nobody waits or a seat already freed.
    #[test]
    fn a_quiet_resident_yields_her_seat_only_while_a_dormant_mind_waits() {
        let hour = |name: &str, acts, writes, grants| MindHour { agent_name: name.into(), acts, writes, lane_grants: grants, ..MindHour::default() };
        let (a, b, c, d) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let residents = vec![
            (a, hour("working", 3, 1, 9)),
            (b, hour("quiet-many-grants", 0, 0, 4)),
            (c, hour("quiet-few-grants", 0, 0, 1)),
            (d, hour("just-seated", 0, 0, 0)),
        ];
        let now = 10 * 3_600_000;
        let seated = |name: &str| Some(if name == "just-seated" { now - 60_000 } else { now - 2 * 3_600_000 });
        let chosen = rotation_candidates(true, &residents, seated, now);
        let names: Vec<&str> = chosen.iter().map(|(_, m)| m.agent_name.as_str()).collect();
        assert_eq!(names, vec!["quiet-few-grants", "quiet-many-grants"], "quiet and tenured only, least served first");
        assert!(rotation_candidates(false, &residents, seated, now).is_empty(), "nobody waits: nobody yields");
        assert!(rotation_candidates(true, &residents, |_| None, now).is_empty(), "unknown tenure never yields");
    }


    // what this catches (card `6d444769`, and Astra's second review of it): the hour is
    // judged by its MINUTES, not by its pull volume. Each two-minute bucket contributes
    // one value — its maximum — so whoever polls most often cannot decide the median.
    #[test]
    fn the_sustained_lane_count_is_the_median_over_time_buckets_not_over_samples() {
        // The window that produced the card: a node holding about three lanes for an
        // hour, whose `lanes_max` read 8 because it touched eight once.
        let mut hour = [0u64; LANE_BUCKETS];
        for (i, b) in hour.iter_mut().enumerate() {
            *b = if i == 0 { 8 } else { 3 };
        }
        assert_eq!(lanes_sustained_of(&hour), Some(3), "one eight-lane bucket is not the hour");

        // ASTRA'S COUNTEREXAMPLE, which defeated the count floor AND the first-to-last
        // span: one healthy sample at t0, then a burst of one-lane samples ten minutes
        // later during a relaunch. Thirty-two samples, ten minutes apart — and only TWO
        // buckets touched, so it is below the bucket floor and buys nothing.
        let mut burst = [0u64; LANE_BUCKETS];
        burst[0] = 8;
        burst[5] = 1; // t=10min, whatever the volume: a bucket's max is one value
        assert_eq!(
            lanes_sustained_of(&burst),
            None,
            "volume buys nothing — only distinct minutes do"
        );

        // A SINGLE RELAUNCH IN A REAL HOUR cannot move the median either (Cormac's
        // condition on #4244, kept): one bucket at 1 among many at 4.
        let mut steady = [0u64; LANE_BUCKETS];
        for b in steady.iter_mut() { *b = 4; }
        steady[7] = 1;
        assert_eq!(lanes_sustained_of(&steady), Some(4), "one bad bucket is not the hour");

        // THE FLOOR IS DISTINCT BUCKETS, not elapsed time and not sample count.
        let mut thin = [0u64; LANE_BUCKETS];
        for i in 0..sustained_buckets() - 1 { thin[i] = 1; }
        assert_eq!(lanes_sustained_of(&thin), None, "a minority of the window's minutes is not sustained");
        thin[sustained_buckets() - 1] = 1;
        assert_eq!(lanes_sustained_of(&thin), Some(1), "a majority of the window has a shape");
    }

    // what this catches (card `6d444769`): a starved roster's verdict and line carry the lanes
    // the hour HELD, not its peak, and the line carries the gap, because the gap is the
    // diagnosis. (Starvation itself is measured, never a minds-per-lane ratio: one slot.)
    #[test]
    fn a_peak_lane_count_can_no_longer_hide_a_starved_roster() {
        let measured = CitizenHealth {
            resident: 16,
            lanes: 8,             // the peak the receipt printed
            lanes_sustained: 3,   // the median of the 699 samples above
            lanes_now: 3,
            lane_starved: 16,
            ..h(16, 8, 15, 0)
        };
        assert_eq!(
            verdict(&measured),
            Verdict::Starved { resident: 16, lanes: 3 },
            "judged on the lanes the hour held, and the verdict SAYS 3 so the line cannot claim otherwise"
        );
        // AND THE GAP IS IN THE LINE, because the gap is the diagnosis.
        assert!(line(&measured, &verdict(&measured)).contains("lanes 3 (peak 8 this hour)"));

    }

    // what this catches (card a18452d6): a node whose only engine a mind's training held read
    // EMPTY twice on enrico (2026-10-27) and was chased as dead. A held hour reads HELD and names
    // the work; an hour with acts is judged as usual even while held.
    #[test]
    fn a_held_engine_reads_held_with_its_work_never_empty() {
        use crate::inference::llama_server::serving_hold::{HeldWork, HoldCause, ServingHold};
        let hold = ServingHold {
            since_ms: 1_793_120_435_262,
            by: HoldCause::Resident {
                work: vec![HeldWork {
                    job: uuid::Uuid::from_u128(0xf633bd36),
                    consumer: "genome-train:f633bd36".into(),
                    base_model: "continuum-ai/qwen2.5-coder-1.5b-instruct-GGUF".into(),
                    engine_pid: 33_971,
                    engine_started_s: 1_793_118_524,
                    port: 58_057,
                }],
            },
        };
        let held = CitizenHealth { held_for: Some(hold.clone()), ..h(0, 0, 0, 0) };
        let v = verdict(&held);
        assert_eq!(v, Verdict::Held { resident: 0, hold });
        let shown = line(&held, &v);
        assert!(shown.contains("HELD") && shown.contains("genome-train:f633bd36") && shown.contains("pid 33971"), "{shown}");
        // An unreadable residency record holds serving too, but confirms no work: the line says
        // ownership is unknown and never claims the engine hosts live work.
        let unknown = CitizenHealth {
            held_for: Some(ServingHold { since_ms: 1_793_120_435_262, by: HoldCause::Unknown { reason: "record unreadable".into() } }),
            ..h(0, 0, 0, 0)
        };
        let unknown_line = line(&unknown, &verdict(&unknown));
        assert!(unknown_line.contains("HELD") && unknown_line.contains("ownership") && unknown_line.contains("record unreadable"), "{unknown_line}");
        assert!(!unknown_line.contains("hosts live work"), "{unknown_line}");
        let acting = CitizenHealth { held_for: held.held_for.clone(), ..h(4, 2, 10, 2) };
        assert_ne!(verdict(&acting).as_str(), "held", "minds that acted are judged on their acts");
    }

    // what this catches: a reading labelled with the configured hour while its counters cover
    // only the time since the last close (read just after a tick, the command said "last 60
    // min: acts 0 ... IDLE" while 66 acts had landed that hour, 2026-11-02). A peek reports the
    // window it covers; a close keeps the closed hour for the next reader.
    #[test]
    fn a_reading_reports_the_window_it_covers_and_the_closed_hour_is_kept() {
        let _closes = LEDGER_CLOSES.lock();
        let opened = continuum_base::time::EpochMs::now().millis().saturating_sub(120_000);
        super::rest_seats::open_window_at_for_test(opened);
        let peek = super::rest_seats::peek_for_test();
        assert!((119..=121).contains(&peek.window_secs), "the window since it opened: {}", peek.window_secs);
        let closed = CitizenHealthModule::new().read();
        assert!(super::rest_seats::last_hour_for_test().is_some_and(|hour| hour == closed), "the closed hour is kept");
    }
