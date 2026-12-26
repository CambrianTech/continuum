#![cfg(test)]
    // Regression for card 7028c695: unserved demand invalidated actual restart
    // geometry while refusal samples also masqueraded as successful service.
    #[test]
    fn requested_growth_and_observed_service_remain_distinct_across_restart() {
        use crate::inference::planning::serving_plan::ServingDemand;
        use crate::inference::resource_admission::PromptSample;

        let local = Uuid::new_v4();
        let registry = WorkingSetRegistry::new();
        let legacy: PersonaDemand = serde_json::from_str(
            r#"{"peak_tokens":2866096,"last_tokens":2866096,"last_seen_ms":1,"turns":1,"sent_peak":2866096}"#,
        ).expect("legacy demand");
        registry.observed.insert(local, legacy);
        let samples = [
            PromptSample::Requested(56_057),
            PromptSample::Served { endpoint: "seat".into(), tokens: 828, geometry: crate::inference::served_window_store::ServedGeometry { model_id: "m".into(), generation: Uuid::new_v4(), per_slot_window: 62_720, lanes: 1 } },
            PromptSample::Served { endpoint: "seat".into(), tokens: 120_000, geometry: crate::inference::served_window_store::ServedGeometry { model_id: "other".into(), generation: Uuid::new_v4(), per_slot_window: 128_000, lanes: 1 } },
        ];
        let requested: Vec<_> = samples.iter().filter_map(PromptSample::requested).collect();
        let growth = registry.sent_median_with(&[local], &requested).expect("requested demand");
        assert!(ServingDemand::new(1, Some(2_866_096)).with_sent_median(Some(growth)).window_target() > 2_048);
        assert_eq!(samples[1].served("seat", Some("m")), Some(828));
        assert_eq!(samples[1].served("other-seat", Some("m")), None);
        assert_eq!(samples[1].served("seat", Some("absent")), None);
        let PromptSample::Served { geometry, .. } = &samples[1] else { unreachable!() };
        assert_eq!(PromptSample::geometry_median(&samples, "seat", geometry), Some(828));
        assert_eq!(PromptSample::geometry_median(&samples, "neighbor-seat", geometry), None);
        let rebound = crate::inference::served_window_store::ServedGeometry {
            generation: Uuid::new_v4(), ..geometry.clone()
        };
        assert_eq!(PromptSample::geometry_median(&samples, "seat", &rebound), None,
            "same model and geometry on a later generation cannot reuse prior usage");
        assert_eq!(WorkingSetRegistry::sent_sample_for_plan(56_057, 828, 2_048), 56_057, "starvation still requests growth");

        assert_eq!(registry.sent_median_of(&[local]), Some(2_866_096), "geometry migration never discards requested demand");
    }


    // what this catches (BigMama's correction on #4197, 2026-09-18): a seat whose floor is
    // its residents' median alone. The 5090 had two residents; the median WAS one SWE
    // prompt (~60k+), so 2 × 49k stayed under the floor and the seat kept one lane while
    // twelve leased-in coders sending ~30k queued on it. Their prompts must pull the median
    // to what the seat actually serves; and a seat with NO local residents but leased-in
    // minds must still have a floor.
    // what this catches (Joel 2026-09-20, "fix it, this is the bug"): the REQUIREMENT is
    // her typical turn, not her peak. Kimi on the 5090: one 176k turn ever, ~30–60k
    // usually — the requirement is the median of recent turns, the peak stays the
    // peak, and a legacy record with no ring falls back to her last turn.
    #[test]
    fn a_minds_requirement_is_her_typical_turn_never_her_peak() {
        let reg = WorkingSetRegistry::new();
        let kimi = Uuid::new_v4();
        for (i, t) in [176_154u32, 29_911, 56_057, 40_448, 45_000, 31_000, 60_000].iter().enumerate() {
            reg.record_in_memory(kimi, *t, i as u64);
        }
        let d = reg.demand_of(kimi).expect("recorded");
        assert_eq!(d.peak_tokens, 176_154);
        assert_eq!(typical_tokens(&d), Some(45_000), "the median of recent turns");
        assert_eq!(requirement_tokens(&d), 45_000);
        let legacy = PersonaDemand { peak_tokens: 176_154, last_tokens: 29_911, last_seen_ms: 0, prev_seen_ms: 0, turns: 5, sent_peak: 0, recent: [0; RECENT_TURNS], recent_next: 0, need_recent: [NeedSample::default(); RECENT_TURNS], need_next: 0, sent_recent: [0; RECENT_TURNS], sent_next: 0, floor_tokens: None, overflow_tokens: None };
        assert_eq!(requirement_tokens(&legacy), 29_911, "no ring: the last turn, never the peak");
        let ser: PersonaDemand = serde_json::from_str(r#"{"peak_tokens":1,"last_tokens":2,"last_seen_ms":3,"turns":4}"#).expect("legacy json");
        assert_eq!(typical_tokens(&ser), None);
        // The ring is bounded: after 40 turns only the last 16 define "typical".
        for i in 0..40u32 {
            reg.record_in_memory(kimi, 100_000 + i, 100 + i as u64);
        }
        let d = reg.demand_of(kimi).expect("recorded");
        assert!(typical_tokens(&d).expect("ring") >= 100_024, "the old small turns aged out");
    }

    // what this catches (Aris on the M5, 2026-11-13, 2b17c41df): a ring her collapses filled
    // (median 35,046 against a full-detail view past her 43,807 grant) kept her requirement low
    // for up to eight more collapses. Her newest demand past the window she was served is her
    // requirement at once; a turn that fits returns her to her typical turn.
    #[test]
    fn a_turn_that_overflowed_its_window_raises_her_requirement_at_once() {
        let reg = WorkingSetRegistry::new();
        let aris = Uuid::new_v4();
        for (i, t) in [34_508u32, 37_283, 41_123, 35_046, 36_287].iter().enumerate() {
            reg.record_in_memory(aris, *t, i as u64);
            reg.record_overflow_in_memory(aris, *t, 109_745);
        }
        let typical = requirement_tokens(&reg.demand_of(aris).expect("recorded"));
        assert_eq!(typical, 36_287, "every turn fit: her typical turn");
        reg.record_in_memory(aris, 63_000, 10);
        reg.record_overflow_in_memory(aris, 63_000, 43_807);
        assert_eq!(requirement_tokens(&reg.demand_of(aris).expect("recorded")), 63_000, "the overflowing turn is her requirement");
        reg.record_in_memory(aris, 40_000, 11);
        reg.record_overflow_in_memory(aris, 40_000, 80_000);
        assert!(requirement_tokens(&reg.demand_of(aris).expect("recorded")) < 63_000, "a turn that fits ends the probe");
    }

    // what this catches (card 70706a9e): the NEED ring learns only from turns the fit
    // HELD. Kimi's wish (untrimmed assembly) ran 99k over a 75,776 seat her turns fitted
    // into every time; gating on the wish × 1.25 read her as "over the grid" at her own
    // seat. The need is the post-fit size of held turns, no headroom; a starved turn
    // (truthful minimum did not fit) or an emptied one (framing only — the 5090's
    // self-sealed 2048) contributes nothing, so the ring can never echo a window.
    // Legacy JSON without the ring reads as no need known.
    #[test]
    fn the_need_ring_learns_only_from_held_turns_and_never_a_windows_echo() {
        // The sample rule, pinned.
        assert_eq!(need_sample(70_000, 3_000, true), Some(70_000), "held: what was sent is the need");
        assert_eq!(need_sample(99_000, 3_000, false), None, "starved: no sample, never the demand");
        assert_eq!(need_sample(828, 828, true), None, "framing only survived: the window's echo, not a turn");
        assert_eq!(need_sample(0, 0, true), None);

        let reg = WorkingSetRegistry::new();
        let kimi = Uuid::new_v4();
        // Wish 99k on every turn; need ~70k on the held ones.
        for i in 0..8u32 {
            reg.record_in_memory(kimi, 99_000 + i, i as u64);
            reg.record_need_in_memory(kimi, NeedSample::Exact(70_000 + i), i as u64);
        }
        let d = reg.demand_of(kimi).expect("recorded");
        assert!(typical_tokens(&d).expect("wish ring") >= 99_000, "the wish is still the wish");
        let need = need_tokens(&d).map(NeedSample::value).expect("need ring");
        assert!((70_000..70_008).contains(&need), "the need is what held: {need}");
        // A legacy record has no need ring: None, and the caller falls back to the wish.
        let ser: PersonaDemand = serde_json::from_str(r#"{"peak_tokens":1,"last_tokens":2,"last_seen_ms":3,"turns":4}"#).expect("legacy json");
        assert_eq!(need_tokens(&ser), None);
        assert_eq!(need_tokens(&d), Some(NeedSample::Exact(need)), "held turns alone are a measurement");
        // Round-trips with the ring.
        let back: PersonaDemand = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        assert_eq!(need_tokens(&back), Some(NeedSample::Exact(need)));
    }

    // what this catches (Aiko on the M5, 2026-11-04): a turn refused for want of 123 tokens is
    // never held, so the held ring never learned it, her need stayed at 17,780 and her grant
    // never grew; 26 refusals in 7 minutes. Her irreducible window raises the need; a later
    // smaller floor lowers it back toward what held, never below.
    #[test]
    fn a_refused_turns_irreducible_window_raises_her_need() {
        let reg = WorkingSetRegistry::new();
        let aiko = Uuid::new_v4();
        for i in 0..8u32 {
            reg.record_need_in_memory(aiko, NeedSample::Exact(17_000 + i), i as u64);
        }
        reg.record_floor_in_memory(aiko, 17_903, 9);
        assert_eq!(need_tokens(&reg.demand_of(aiko).expect("recorded")), Some(NeedSample::Exact(17_903)), "the refused turn's floor is her need");
        reg.record_floor_in_memory(aiko, 12_000, 10);
        let need = need_tokens(&reg.demand_of(aiko).expect("recorded")).map(NeedSample::value).expect("need");
        assert!((17_000..17_008).contains(&need), "a smaller floor falls back to what held: {need}");
        let fresh = Uuid::new_v4();
        reg.record_floor_in_memory(fresh, 9_000, 1);
        assert_eq!(need_tokens(&reg.demand_of(fresh).expect("recorded")), Some(NeedSample::Exact(9_000)), "no held turn yet: the floor alone");
        let back: PersonaDemand = serde_json::from_str(&serde_json::to_string(&reg.demand_of(fresh).expect("recorded")).expect("ser")).expect("de");
        assert_eq!(back.floor_tokens, Some(9_000), "persisted across a restart");
    }

    #[test]
    fn the_typical_prompt_includes_the_prompts_a_seat_serves_for_other_nodes() {
        let reg = WorkingSetRegistry::new();
        let local = Uuid::new_v4();
        reg.record_sent_in_memory(local, 64_000, 1);
        // what this catches (the 5090, 2026-09-20): a sample taken at a window that
        // trimmed the turn is the window echoed back, never demand — the seat's typical
        // prompt read 828 under a 2048 window while every real prompt was 56k, and the
        // window sealed itself. At a starved window the untrimmed demand is the sample;
        // at a window that held the turn, what was sent is.
        assert_eq!(WorkingSetRegistry::sent_sample_for_plan(56_057, 828, 2048), 56_057, "starved: the demand votes");
        assert_eq!(WorkingSetRegistry::sent_sample_for_plan(30_000, 25_000, 64_000), 25_000, "held: what was sent votes");
        assert_eq!(WorkingSetRegistry::sent_sample_for_plan(30_000, 25_000, 0), 25_000, "no window known: the sent figure stands");
        assert_eq!(reg.sent_median_of(&[local]), Some(64_000), "one resident: her prompt is the median");
        // twelve leased-in coders at ~30k pull the typical prompt to theirs
        let leased: Vec<u32> = (0..12).map(|i| 30_000 + i * 100).collect();
        let m = reg.sent_median_with(&[local], &leased).expect("a pool");
        assert!(m < 40_000, "the median follows the grid's prompts, not the one resident's: {m}");
        assert!(m >= 30_000);
        // no local residents at all, only leased-in: still a floor
        assert_eq!(reg.sent_median_with(&[], &[30_000, 32_000, 34_000]), Some(32_000));
        // zeros are not samples on either side
        assert_eq!(reg.sent_median_with(&[], &[0, 0]), None);
        assert_eq!(reg.sent_median_of(&[Uuid::new_v4()]), None);
    }

    use super::*;
    use super::need::p90;

    fn p(n: u8) -> Uuid {
        Uuid::from_bytes([n; 16])
    }

    // what this catches: the thermostat-inside-the-thermometer failure. Demand ABOVE
    // the window currently served is the only signal that can ever grow the window, so
    // the registry must accept and keep it rather than clamping to anything it knows
    // about the current serving state. If this ever starts capping, an 8k-served
    // citizen can never report that her turn wanted 47k, and the window is frozen at
    // whatever it was first set to — which is the exact bug this module replaces.
    #[test]
    fn demand_far_above_the_current_window_is_recorded_not_clamped() {
        let reg = WorkingSetRegistry::new();
        reg.record_in_memory(p(1), 47_000, 1_000);
        assert_eq!(reg.ceiling(), Some(47_000));
        assert_eq!(reg.demand_of(p(1)).map(|d| d.peak_tokens), Some(47_000));
    }

    // what this catches: averaging a coding turn with idle chatter into a window that
    // serves neither. The high-water mark is the point — a later small turn must not
    // walk the ceiling back down, or one quiet minute re-strangles the next code turn.
    #[test]
    fn a_later_smaller_turn_never_lowers_the_peak() {
        let reg = WorkingSetRegistry::new();
        reg.record_in_memory(p(1), 40_000, 1_000);
        reg.record_in_memory(p(1), 900, 2_000);
        let d = reg.demand_of(p(1)).expect("observed");
        assert_eq!(d.peak_tokens, 40_000, "peak is the high-water mark");
        assert_eq!(d.last_tokens, 900, "…and the latest is kept alongside it");
        assert_eq!(d.turns, 2);
        assert_eq!(reg.ceiling(), Some(40_000));
    }

    // what this catches: provisioning the host for one citizen and starving the other.
    // Lanes share one served window, so the ceiling must be the MAX across minds — the
    // busiest resident is the one whose demand decides whether the lane is big enough.
    #[test]
    fn the_ceiling_is_the_busiest_minds_demand_not_an_average() {
        let reg = WorkingSetRegistry::new();
        reg.record_in_memory(p(1), 6_000, 1_000);
        reg.record_in_memory(p(2), 31_000, 1_000);
        reg.record_in_memory(p(3), 4_000, 1_000);
        assert_eq!(reg.ceiling(), Some(31_000));
    }

    // what this catches: the measure-the-clamp trap on the reply reserve. A turn that
    // stopped at its output cap is a CLAMPED observation: read as a size it would freeze
    // the reserve at whatever strangled it. It is kept as a BOUND (her answer is above what
    // she wrote), never a size and never a guessed factor; the peak is what was written.
    #[test]
    fn a_capped_emission_records_its_bound_and_an_uncapped_one_verbatim() {
        let reg = WorkingSetRegistry::new();
        reg.record_emission_in_memory(p(1), MeasuredEmission::new(2_500, 0, EmissionStop::Landed), 1_000);
        assert_eq!(reg.emission_of(p(1)).map(|e| e.peak_tokens), Some(2_500));
        reg.record_emission_in_memory(p(1), MeasuredEmission::new(3_000, 0, EmissionStop::CutMidAnswer), 2_000);
        let e = reg.emission_of(p(1)).expect("observed");
        assert_eq!(e.peak_tokens, 3_000, "the peak is what was written, never a factor of it");
        assert_eq!(e.answer_samples[1], ChannelSample::AtLeast { at_least: 3_000 }, "a Length stop is a bound, not a measurement");
        assert_eq!(e.turns, 2);
        // A later small reply lowers the peak, but only by the decay step — it must not
        // collapse to the size of one ack (that is the tiny-talker trap the floor exists
        // for), and it must not stay pinned either (that is the ratchet that poisoned a
        // citizen's emission.json at 16,384 and left her 297 tokens of context).
        reg.record_emission_in_memory(p(1), MeasuredEmission::new(40, 0, EmissionStop::Landed), 3_000);
        let decayed = reg
            .emission_of(p(1))
            .map(|e| e.peak_tokens)
            .expect("observed");
        assert!(decayed < 3_000, "a peak that can only rise is a ratchet");
        assert!(decayed > 40, "one small reply must not erase a real measurement");
        assert_eq!(decayed, 3_000 * 7 / 8);
    }

    // what this catches: the poisoned-record half of the 2026-09-18 identity defect. A
    // capped turn recorded at DOUBLE (before 2026-11-07), and with an all-time `.max()` that value outlived
    // every restart because emission.json is persisted on purpose ("a restart is a pause").
    // One truncation therefore reserved half of every future window forever. The decay must
    // make such a record heal ON ITS OWN — no migration, no operator step, no command —
    // because the citizens carrying poisoned files are the ones least able to ask for help.
    #[test]
    fn a_peak_that_was_never_real_heals_itself_without_a_migration() {
        let reg = WorkingSetRegistry::new();
        // Exactly the poisoned value read off a real citizen's emission.json (written when a cut
        // recorded double; a persisted file still carries it, so the decay must still heal it).
        reg.record_emission_in_memory(p(7), MeasuredEmission::new(16_384, 0, EmissionStop::Landed), 1_000);
        assert_eq!(
            reg.emission_of(p(7)).map(|e| e.peak_tokens),
            Some(16_384),
            "fixture must reproduce the poisoning, not assume it"
        );

        // Her actual replies are a few hundred tokens. Within a work session of them the
        // measurement must come back to something a reply-sized reserve can be built on.
        for turn in 2..=40u64 {
            reg.record_emission_in_memory(p(7), MeasuredEmission::new(300, 0, EmissionStop::Landed), turn * 1_000);
        }
        let healed = reg
            .emission_of(p(7))
            .map(|e| e.peak_tokens)
            .expect("observed");
        assert!(
            healed <= 2_048,
            "a peak that was never real is still {healed} after 39 honest turns"
        );
        assert!(healed >= 300, "and it must not fall below what she actually writes");
    }

    // what this catches: a restart that demotes her. The registry is in-memory, so
    // before persistence a reboot erased every measurement and the planner fell back
    // to the cold-start constant until enough turns re-measured — observed live
    // 2026-08-06, where a measured 24,126 window fell to 16,384 across one reboot and
    // the citizens were re-strangled until they earned it back. Joel's standard for a
    // restart is a PAUSE, not a death.
    #[test]
    // regression for the Kimi allowance ratchet (BigMama, 2026-09-26): 41% of her
    // requests failed and the failed ones were the LARGE ones — a think-only cut
    // doubled the need, the allowance grew to hold it, and the longer pass died at
    // the turn deadline instead of landing. Revised on Cormac's review of #4406:
    // halving the cut was a ratchet the other way once the loop closed, and a cut
    // mid-answer is the write that needed room.
    // what this catches: with the loop CLOSED (each cap is the previous need), a run
    // of think-only cuts moves neither the need nor the peak; a mid-answer cut grows
    // only its channel and the peak is the sum, never output × 2; classification is
    // by channel.
    fn an_unanswered_turn_is_not_her_need() {
        // what this catches (the M5, 2026-11-29 18:25Z): 18 of Atlas's 19 turns stopped on their
        // own after 2-70 tokens with no text; classified Landed, each pushed answer 0 into her need
        // ring, and her measured need fell to reasoning 13 + answer 1.
        assert_eq!(EmissionStop::classify(false, false), EmissionStop::Unanswered { at_think_budget: false });
        let reg = WorkingSetRegistry::default();
        for t in 0..4u64 {
            reg.record_emission_in_memory(p(12), MeasuredEmission::new(1_400, 1_000, EmissionStop::Landed), t);
        }
        let landed = reg.need_of(p(12)).expect("need measured");
        for (t, out) in [28u32, 70, 2, 47, 5, 41].into_iter().enumerate() {
            reg.record_emission_in_memory(p(12), MeasuredEmission::new(out, out, EmissionStop::classify(false, false)), 10 + t as u64);
        }
        let after = reg.need_of(p(12)).expect("need measured");
        assert_eq!((after.reasoning, after.answer, after.turns), (landed.reasoning, landed.answer, landed.turns), "unanswered turns leave her need as her answered turns measured it");
        assert_eq!(reg.emission_of(p(12)).expect("recorded").last_tokens, 41, "the peak side still takes each turn verbatim");
    }

    #[test]
    fn a_think_only_cut_moves_nothing_and_a_mid_answer_cut_grows_only_its_channel() {
        let reg = WorkingSetRegistry::default();
        // Her landed shape: ~6.4k-token turns, mostly think.
        for t in 0..3u64 {
            reg.record_emission_in_memory(p(9), MeasuredEmission::new(6_448, 6_000, EmissionStop::Landed), t);
        }
        let landed = reg.need_of(p(9)).expect("need measured");
        let peak_landed = reg.emission_of(p(9)).expect("recorded").peak_tokens;
        // The closed loop: every turn is a think-only cut at the cap the last need set.
        let mut cap = landed.total();
        for t in 0..(NEED_SAMPLES as u64 + 4) {
            reg.record_emission_in_memory(p(9), MeasuredEmission::new(cap, cap, EmissionStop::classify(true, false)), 100 + t);
            let need = reg.need_of(p(9)).expect("need measured");
            assert_eq!(
                (need.reasoning, need.answer, need.turns),
                (landed.reasoning, landed.answer, landed.turns),
                "a think-only cut is not a sample: the need does not move (turn {t})"
            );
            if t >= 1 {
                assert!(need.reasoning_at_least.is_some(), "the cuts are kept as her lower bound (turn {t})");
            }
            let e = reg.emission_of(p(9)).expect("recorded");
            assert_eq!(e.last_tokens, cap, "the peak side takes the cut verbatim");
            assert!(e.peak_tokens <= peak_landed.max(cap), "never output × 2: peak {}", e.peak_tokens);
            cap = need.total();
        }
        // A cut inside the ANSWER is the growth path, on that channel only: the answer is a
        // bound, the think verbatim, and the peak the output as written, never doubled.
        reg.record_emission_in_memory(p(8), MeasuredEmission::new(7_003, 7_000, EmissionStop::classify(true, true)), 1);
        assert_eq!(reg.emission_of(p(8)).expect("recorded").peak_tokens, 7_003, "7,003, not 14,006");
        reg.record_emission_in_memory(p(7), MeasuredEmission::new(7_000, 1_000, EmissionStop::classify(true, true)), 1);
        let write = reg.emission_of(p(7)).expect("recorded");
        assert_eq!(
            (write.peak_tokens, write.answer_samples[0], write.reasoning_samples[0]),
            (7_000, ChannelSample::AtLeast { at_least: 6_000 }, 1_000)
        );
        // Classification is by channel; only a cap hit is a cut.
        assert_eq!(EmissionStop::classify(false, false), EmissionStop::Unanswered { at_think_budget: false });
        assert_eq!(EmissionStop::classify(false, true), EmissionStop::Landed);
        assert_eq!(EmissionStop::classify(true, false), EmissionStop::CutMidThought);
        assert_eq!(EmissionStop::classify(true, true), EmissionStop::CutMidAnswer);
    }

    // what this catches (Joel, 2026-12-13: a refusal "should bubble up ... so the orchestrator helps adjust/fit"):
    // a mind's changed need sitting in the ledger until some unrelated event made the grants publisher evaluate. A
    // changed need or floor wakes it at once.
    #[tokio::test]
    async fn a_changed_demand_wakes_the_orchestrator() {
        let home = tempfile::tempdir().expect("tmp home");
        let reg = WorkingSetRegistry::with_store(continuum_kernel::system_resources::disk_reporters::TrackedDir::new("personas", home.path().join("personas")).writer());
        let her = p(12);
        let mut moves = crate::capacity::window_grant::demand_moves();
        moves.borrow_and_update();
        reg.record_need(her, NeedSample::AtLeast { at_least: 90_000 }, 1);
        assert!(moves.has_changed().expect("the sender lives"), "a new need wakes the publisher");
        moves.borrow_and_update();
        reg.record_floor(her, 40_000, 2);
        assert!(moves.has_changed().expect("the sender lives"), "a new floor wakes the publisher");
    }

    // what this catches (card cec2c526): her dreams' distillation need lives in its own file and
    // survives a restart without a window-demand file, so a reboot never sends her first dream back
    // to her act's room; and a dream never writes her act need.
    #[test]
    fn a_distillation_need_survives_a_restart_in_its_own_file() {
        let home = tempfile::tempdir().expect("tmp home");
        let class = || continuum_kernel::system_resources::disk_reporters::TrackedDir::new("personas", home.path().join("personas")).writer();
        let persona = p(11);
        let before = WorkingSetRegistry::with_store(class()).measuring(Activity::Distill);
        let _ = before.record_emission(persona, MeasuredEmission::new(640, 240, EmissionStop::Landed), 1_000);

        let acts = WorkingSetRegistry::with_store(class());
        acts.rehydrate(persona);
        assert_eq!(acts.need_of(persona), None, "a dream never writes her act need");

        let after = WorkingSetRegistry::with_store(class()).measuring(Activity::Distill);
        after.rehydrate(persona);
        assert_eq!(after.need_of(persona), before.need_of(persona), "her lesson need is not re-earned per boot");
    }

    #[test]
    fn a_measured_peak_survives_a_restart_so_a_reboot_is_a_pause_not_a_demotion() {
        let home = tempfile::tempdir().expect("tmp home");
        // The registry persists through its disk class; this test's class is its own root, never
        // the shared home (no global is touched, so the parallel suite stays independent).
        let class = || continuum_kernel::system_resources::disk_reporters::TrackedDir::new("personas", home.path().join("personas")).writer();

        let persona = p(9);
        let before = WorkingSetRegistry::with_store(class());
        before.record(persona, 24_126, 32_768, 1_000);
        let _ = before.record_emission(persona, MeasuredEmission::new(321, 200, EmissionStop::Landed), 1_001);
        assert_eq!(before.ceiling(), Some(24_126));

        // A fresh process: new registry, nothing in memory.
        let after = WorkingSetRegistry::with_store(class());
        assert_eq!(
            after.ceiling(),
            None,
            "a new registry starts genuinely empty"
        );
        assert_eq!(after.rehydrate_all(), 1);
        assert_eq!(
            after.ceiling(),
            Some(24_126),
            "her measured window must survive the restart, not be re-earned turn by turn"
        );

        assert_eq!(after.emission_of(persona), before.emission_of(persona));
        assert_eq!(
            after.emission_of(persona).map(|e| (e.need_turns, e.reasoning_samples[0], e.answer_samples[0])),
            Some((1, 200, ChannelSample::Exact(121))),
            "the channel split rides the same file: her reasoning need is not re-earned per boot"
        );
        assert!(home.path().join("personas").join(persona.to_string()).join("working-set.json").is_file(), "written under the class, in her own directory");
    }

    // what this catches (the M5, 2026-09-20 20:58–21:14Z): an allowance sized in time alone
    // (20 s × 12 tok/s = 240) cannot hold a thinking pass; Qwen3.8 ended two turns inside
    // the reasoning channel (`think_only reasoning_len=2730`, `2112`). The need is the p90
    // of recent turns per channel, as measured (no headroom: the claim grows the grant); it
    // is UNKNOWN (None) before a turn lands and for a legacy emission file; a Length stop with no answer is not a need
    // sample; the ring keeps the last 16 so one loud turn ages out.
    #[test]
    fn the_reasoning_need_is_a_p90_as_measured_and_unknown_before_it_is_measured() {
        let reg = WorkingSetRegistry::new();
        assert_eq!(reg.need_of(p(3)), None, "never measured: unknown, not zero");
        reg.record_emission_in_memory(p(3), MeasuredEmission::new(1_000, 700, EmissionStop::Landed), 1);
        let one = reg.need_of(p(3)).expect("one landed turn is measured");
        assert_eq!((one.reasoning, one.answer, one.turns), (700, 300, 1), "one sample's p90 is that sample");
        reg.record_emission_in_memory(p(3), MeasuredEmission::new(1_200, 900, EmissionStop::Landed), 2);
        reg.record_emission_in_memory(p(3), MeasuredEmission::new(900, 600, EmissionStop::Landed), 3);
        let need = reg.need_of(p(3)).expect("measured");
        assert_eq!((need.reasoning, need.answer, need.turns), (900, 300, 3), "p90 of 3 is the max");
        assert_eq!(need.total(), 1_200);
        // A Length stop with NO answer cut the think: the peak takes it, the need ring
        // does not (Cormac's review of #4406 — doubling it here was the ratchet).
        reg.record_emission_in_memory(p(3), MeasuredEmission::new(768, 768, EmissionStop::CutMidThought), 4);
        let need = reg.need_of(p(3)).expect("measured");
        assert_eq!((need.reasoning, need.turns), (900, 3), "a think-only cut is not a need sample");
        // A Length stop WITH an answer cut the answer: that channel records as its bound.
        reg.record_emission_in_memory(p(3), MeasuredEmission::new(1_000, 600, EmissionStop::CutMidAnswer), 5);
        assert_eq!(reg.emission_of(p(3)).map(|e| e.answer_samples[3]), Some(ChannelSample::AtLeast { at_least: 400 }));
        // The ring: sixteen quiet turns age the loud one out.
        for t in 6..=22u64 {
            reg.record_emission_in_memory(p(3), MeasuredEmission::new(400, 300, EmissionStop::Landed), t);
        }
        let need = reg.need_of(p(3)).expect("measured");
        assert_eq!((need.reasoning, need.answer, need.turns), (300, 100, 16));
        // A legacy emission.json (no rings) reads as no need — never a zero need.
        let legacy: PersonaEmission =
            serde_json::from_str(r#"{"peak_tokens":2500,"last_tokens":2500,"last_seen_ms":1,"turns":9}"#).unwrap();
        assert_eq!(legacy.need_turns, 0);
        reg.emitted.insert(p(4), legacy);
        assert_eq!(reg.need_of(p(4)), None);
        assert_eq!(p90(&[]), 0);
        assert_eq!(p90(&[100; 10]), 100);
        assert_eq!(p90(&[1, 2, 3, 4, 5, 6, 7, 8, 9, 10]), 9, "the 9th of ten");
    }

    // what this catches: an invented number standing in for missing data. Before any
    // turn is measured there IS no measurement, and this must say so — the cold-start
    // decision belongs to the serving planner, in one place, not smuggled in here as a
    // default that every caller then inherits without noticing.
    #[test]
    fn no_observations_reports_absence_never_a_stand_in_number() {
        let reg = WorkingSetRegistry::new();
        assert_eq!(reg.ceiling(), None);
        assert_eq!(reg.observed_personas(), 0);
        // A zero-token turn is a defect signal elsewhere, not an observation here.
        reg.record(p(1), 0, 32_768, 1_000);
        assert_eq!(
            reg.ceiling(),
            None,
            "a zero demand must not register as data"
        );
    }

    // what this catches (the M5, 2026-09-21): `placement_switch` read a mind's seat
    // requirement as `sent_median_of(&[her]).or(node_median)` — so a mind who had sent
    // nothing yet was judged against the median of EVERY resident's sent peak, and
    // `seat_starves` feeds `FallHome`, so she was EVICTED on a number that was not hers.
    //
    // The sibling test above pins this median for lane SIZING, which is what it is for.
    // This one pins the fact that made it wrong for ADMISSION: on a node hosting one huge
    // prompt, the population's answer is the outlier, and it can exceed every seat on the
    // grid while the small mind being judged fits easily. Benchy peaks ~110k; Aiko wants
    // 22-24k and Atlas 21-35k; all three were walked off the same 75,776 seat that holds
    // the latter two with room to spare. Size lanes with the population; admit a mind on
    // her own demand, or on the serve floor when she has none.
    #[test]
    fn the_population_median_sizes_lanes_and_must_never_admit_a_mind() {
        let reg = WorkingSetRegistry::new();
        let benchy = Uuid::new_v4();
        let aiko = Uuid::new_v4();
        reg.record_sent_in_memory(benchy, 110_396, 0);
        reg.record_sent_in_memory(aiko, 24_226, 0);

        assert_eq!(reg.sent_median_of(&[aiko]), Some(24_226), "her own demand is hers");
        let population = reg.sent_median_of(&[benchy, aiko]).expect("two residents");
        assert_eq!(population, 110_396, "the population's answer IS the outlier here");
        assert!(
            population > 75_776 && 24_226 < 75_776,
            "and it exceeds the widest seat on the grid while she fits it — the eviction this removes",
        );
    }
    // what this catches (Cormac on #4409): with the loop CLOSED and a thinking model that
    // thinks to whatever budget it is given, a think stopped AT its budget (her allowance past
    // her measured answer, `act_room::act_reasoning_budget`) must not teach the need ring the
    // budget — verbatim, each turn's shorter answer would shrink the next allowance geometrically;
    // recorded at the allowance it would compound toward the reserve instead. Skipped as a
    // sample, the allowance holds exactly at her landed shape.
    #[test]
    fn a_think_stopped_at_the_budget_never_contracts_the_allowance() {
        let reg = WorkingSetRegistry::default();
        for t in 0..3u64 {
            reg.record_emission_in_memory(p(6), MeasuredEmission::new(6_448, 6_000, EmissionStop::Landed), t);
        }
        let landed = reg.need_of(p(6)).expect("need measured");
        let mut allowance = landed.total();
        let first = allowance;
        for t in 0..(NEED_SAMPLES as u64 + 4) {
            let budget = allowance - landed.answer; // her allowance past her measured answer
            let answer = 300u32;
            let stop = EmissionStop::classify_with_budget(false, true, budget, Some(budget), allowance);
            assert_eq!(stop, EmissionStop::ThinkBudgetHit { allowance }, "turn {t}");
            reg.record_emission_in_memory(p(6), MeasuredEmission::new(budget + answer, budget, stop), 100 + t);
            let next = reg.need_of(p(6)).expect("need measured").total();
            // A budget-hit is not a sample: the need ring keeps her landed shape exactly,
            // so the allowance neither contracts toward the floor nor compounds toward
            // the reserve (recorded at the allowance it went 8k → 184k in 20 turns).
            assert_eq!(next, first, "the allowance moved on a censored sample at turn {t}");
            allowance = next;
        }
        assert_eq!(allowance, first, "over the whole loop: {first} → {allowance}");
        // The control: the same sequence recorded verbatim contracts. The ring's p90
        // lags a whole ring (the second-largest of the last NEED_SAMPLES), so each 15/16
        // step shows only per ring turnover; ten turnovers make the geometric shrink
        // toward 20 × answer unmistakable.
        let reg2 = WorkingSetRegistry::default();
        for t in 0..3u64 {
            reg2.record_emission_in_memory(p(5), MeasuredEmission::new(6_448, 6_000, EmissionStop::Landed), t);
        }
        let answer2 = reg2.need_of(p(5)).expect("need measured").answer;
        let mut a2 = reg2.need_of(p(5)).expect("need measured").total();
        let start2 = a2;
        for t in 0..(NEED_SAMPLES as u64 * 10) {
            let budget = a2.saturating_sub(answer2); // her allowance past her measured answer
            reg2.record_emission_in_memory(p(5), MeasuredEmission::new(budget + 300, budget, EmissionStop::classify(false, true)), 200 + t);
            a2 = reg2.need_of(p(5)).expect("need measured").total();
        }
        assert!(a2 < start2, "the control: verbatim samples contract ({start2} → {a2})");
    }

    // what this catches: the lane floor sized by a lifetime peak (the M5, 2026-10-28: sent_peaks
    // of 188-370k against recent turns of 20-43k set a 423,945-token requirement, every runnable
    // plan was refused, and four residents shared one 27,904-token slot). The floor follows her
    // recent growth samples; a legacy record with only a peak stands on her typical demand.
    #[test]
    fn a_historic_giant_turn_stops_setting_the_lane_floor() {
        let reg = WorkingSetRegistry::new();
        let (aris, benchy) = (Uuid::new_v4(), Uuid::new_v4());
        reg.record_sent_in_memory(aris, 370_493, 1);
        reg.record_sent_in_memory(benchy, 339_156, 1);
        for turn in 0..RECENT_TURNS as u32 {
            reg.record_sent_in_memory(aris, 21_000 + turn, 2);
            reg.record_sent_in_memory(benchy, 24_000 + turn, 2);
        }
        let floor = reg.sent_median_of(&[aris, benchy]).expect("two residents");
        assert!(floor < 30_000, "the floor follows recent turns, not the 339k-370k peaks: {floor}");
        assert_eq!(reg.sent_ceiling_of(&[aris, benchy]), Some(24_000 + RECENT_TURNS as u32 - 1));
        let legacy = PersonaDemand { sent_peak: 339_156, recent: [35_000; RECENT_TURNS], ..PersonaDemand::default() };
        assert_eq!(growth_sample(&legacy), Some(35_000), "a record from before the ring stands on her typical turn");
        assert_eq!(growth_sample(&PersonaDemand { sent_peak: 9_000, ..PersonaDemand::default() }), Some(9_000));
        // A mind that never sent a growth sample sets no floor, however large her typical turn:
        // the re-home tests' plans moved when such a record contributed one (#5579 CI).
        let never_sent = PersonaDemand { recent: [35_000; RECENT_TURNS], ..PersonaDemand::default() };
        assert_eq!(growth_sample(&never_sent), None);
    }

// what this catches: the allowance policy and the hour line disagreeing on one generation, and a
// stream that reports no usage read as empty. ONE classification drives both, from presence: a
// length cut carrying an answer with usage missing is a cut in the answer for the policy AND the
// counter (Codex on #5616); a landed turn with only reasoning ended in her think, one with nothing
// is empty, and an answer or call is landed whatever its token counts (Fable and Codex on #5616).
#[test]
fn every_completed_generation_maps_to_exactly_one_counted_stop() {
    use continuum_vitals::health_ledger::Stop;
    // (length cut, answered, reasoned, reasoning tokens vs a budget of 100) -> (policy, counter)
    let cases = [
        (false, true, true, 0, EmissionStop::Landed, Stop::Landed),
        (false, true, false, 0, EmissionStop::Landed, Stop::Landed),
        (false, false, true, 0, EmissionStop::Unanswered { at_think_budget: false }, Stop::ThinkEnded),
        (false, false, false, 0, EmissionStop::Unanswered { at_think_budget: false }, Stop::Empty),
        (true, true, true, 0, EmissionStop::CutMidAnswer, Stop::CutAnswer),
        (true, true, false, 0, EmissionStop::CutMidAnswer, Stop::CutAnswer),
        (true, false, true, 0, EmissionStop::CutMidThought, Stop::CutThink),
        (false, true, true, 100, EmissionStop::ThinkBudgetHit { allowance: 400 }, Stop::ThinkBudget),
    ];
    for (cut, answered, reasoned, reasoning, policy, counter) in cases {
        let stop = EmissionStop::classify_with_budget(cut, answered, reasoning, Some(100), 400);
        assert_eq!(stop, policy, "policy class for {:?}", (cut, answered, reasoned, reasoning));
        assert_eq!(stop.counted(answered, reasoned), counter, "counted class for {:?}", (cut, answered, reasoned, reasoning));
    }
}

// what this catches (Benchy on the M5, 2026-10-31): a cut think recorded as nothing, so a
// mind whose thinks grew past her grant kept a need read only from the short turns that
// landed (520 while she thought 597+), and the grant never grew. A cut is a lower bound: two
// cuts in her top tenth raise `reasoning_at_least` past them, and the landed need, the one
// the grant reads today, does not move.
#[test]
fn a_cut_think_raises_the_lower_bound_and_never_the_landed_need() {
    let reg = WorkingSetRegistry::default();
    for t in 0..10u64 {
        reg.record_emission_in_memory(p(7), MeasuredEmission::new(416 + 60, 416, EmissionStop::Landed), t);
    }
    let landed = reg.need_of(p(7)).expect("need measured");
    assert_eq!((landed.reasoning, landed.reasoning_at_least), (416, None), "an uncut mind: no bound");
    reg.record_emission_in_memory(p(7), MeasuredEmission::new(597, 597, EmissionStop::CutMidThought), 10);
    let one = reg.need_of(p(7)).expect("need measured");
    assert_eq!(one.reasoning_at_least, None, "one cut in eleven is not her top tenth");
    reg.record_emission_in_memory(p(7), MeasuredEmission::new(610, 610, EmissionStop::CutMidThought), 11);
    let two = reg.need_of(p(7)).expect("need measured");
    assert_eq!(two.reasoning_at_least, Some(610), "past the largest cut: at least 610");
    assert_eq!((two.reasoning, two.answer), (landed.reasoning, landed.answer), "the landed need is unchanged");
    // A cut ages out with her turns, so the bound can fall again.
    for t in 12..(12 + NEED_SAMPLES as u64) {
        reg.record_emission_in_memory(p(7), MeasuredEmission::new(476, 416, EmissionStop::Landed), t);
    }
    assert_eq!(reg.need_of(p(7)).expect("need measured").reasoning_at_least, None, "old cuts age out");
    // A file written before cuts were kept loads with none, which is what it recorded.
    let legacy: PersonaEmission = serde_json::from_str(
        r#"{"peak_tokens":1,"last_tokens":1,"last_seen_ms":1,"turns":1}"#,
    )
    .expect("an emission without the cut ring");
    assert_eq!(legacy.cut_count, 0);
}

// what this catches: the 8k → 184k compounding (`EmissionStop::ThinkBudgetHit`) coming back
// through the bound. A thinking model fills whatever it is given, so every turn is cut at its
// grant. Composed with the reply side's rule (want = max(need, min(bound, time term)), only
// when a rate is measured), the grant rises to the time term and stays there: never past it.
#[test]
fn a_mind_that_fills_every_grant_stops_at_the_time_term() {
    let reg = WorkingSetRegistry::default();
    for t in 0..3u64 {
        reg.record_emission_in_memory(p(8), MeasuredEmission::new(500, 400, EmissionStop::Landed), t);
    }
    let time_term = 2_000u32;
    let mut grant = 0;
    for t in 0..(4 * NEED_SAMPLES as u64) {
        let need = reg.need_of(p(8)).expect("need measured");
        let bound = need.reasoning_at_least.map_or(0, |at_least| at_least.saturating_add(need.answer));
        grant = need.total().max(bound.min(time_term));
        assert!(grant <= time_term, "turn {t}: grant {grant} past the time term");
        reg.record_emission_in_memory(p(8), MeasuredEmission::new(grant, grant, EmissionStop::CutMidThought), 10 + t);
    }
    assert_eq!(grant, time_term, "the upward test reaches the measured ceiling");
}

#[test]
fn the_product_limit_p90_is_the_landed_p90_without_cuts_and_only_rises_with_them() {
    let landed: Vec<u32> = (1..=10).map(|i| i * 100).collect();
    assert_eq!(need::reasoning_at_least(&landed, &[], 0), None, "no cut: no bound");
    // A cut BELOW the landed p90 moves its mass to longer turns: it may raise the estimate.
    let low = need::reasoning_at_least(&landed, &[150, 160], 0).expect("a positive estimate");
    assert!(low >= p90(&landed), "{low} below the landed p90");
    // Cuts holding the top tenth: the p90 is past every landed think.
    assert_eq!(need::reasoning_at_least(&landed, &[1_100, 1_200], 0), Some(1_200));
    assert_eq!(need::reasoning_at_least(&landed, &[1_100, 1_200], 1_200), None, "only where higher");
}

// what this catches: (the M5, 2026-11-04) a censored bound granted all one sequence holds
// (125,696 -> {Aiko: 114,592}, three residents dark 20 min; `within` now clamps a bound to its
// value); (the M5, 2026-11-09) censored needs dropped from her residency, which pinned a mind whose
// own price chose more than her grant at that grant forever; and (BigMama, 2026-11-11) a bound read
// as an exact need, never granted above the ceiling, so Sahar parked for good. A censored need is
// her act's PRICED window: her residency is granted its value, never a whole sequence, and a bound
// past the ceiling is granted the ceiling, never parked.
#[test]
fn a_censored_need_raises_her_residency_by_its_value_never_to_a_whole_sequence() {
    use crate::inference::planning::window_allocator::Measure;
    let reg = WorkingSetRegistry::new();
    let aiko = Uuid::new_v4();
    let would_have_held = 114_592;
    for t in 0..9u64 {
        reg.record_in_memory(aiko, 48_000, t);
        // Five of nine acts overflowed; the rest were held at her budgeter's floor.
        let sample = if t % 2 == 0 { NeedSample::AtLeast { at_least: would_have_held } } else { NeedSample::Exact(30_000) };
        reg.record_need_in_memory(aiko, sample, t);
    }
    let demand = reg.demand_of(aiko).expect("recorded");
    assert_eq!(need_tokens(&demand), Some(NeedSample::AtLeast { at_least: would_have_held }), "the measurement keeps the bound, typed as one");
    assert_eq!(resident_need(&demand).map(|need| need.value().get()), Some(would_have_held), "residency reads her need, censored samples included");
    let requirement = &requirements_for(&[aiko], &reg)[0];
    assert_eq!(requirement.wish.map(|w| w.get()), Some(48_000), "the bound raises no wish");
    let Measure::Held { need, .. } = requirement.measure else { panic!("a held need: {requirement:?}") };
    assert!(need.is_bound(), "a bound stays a bound, so admission can clamp it: {need:?}");
    // granted its value, within her wish with the sent headroom (48,000 x 1.25), never a sequence
    assert_eq!(need.value().get(), 60_000, "granted its value up to her wish");
    assert_eq!(need.within(262_144).get(), 60_000, "under a roomy ceiling: its value, never a whole sequence");
    assert_eq!(need.within(58_112).get(), 58_112, "past the ceiling: the ceiling, never parked (Sahar)");
}

// what this catches (Codex on #5931): a bound clamped below her irreducible floor. A floor between
// the ceiling and the bound must stand and wait; a floor at the bound is still a floor; a floor
// under the ceiling raises what the bound clamps to and never lowers it.
#[test]
fn a_bound_is_clamped_to_the_ceiling_never_below_her_floor() {
    let reg = WorkingSetRegistry::new();
    let her = Uuid::new_v4();
    let need_at = |floor: u32, ceiling: u32| {
        reg.record_need_in_memory(her, NeedSample::AtLeast { at_least: 116_240 }, 1);
        reg.record_floor_in_memory(her, floor, 1);
        resident_need(&reg.demand_of(her).expect("recorded")).expect("a need").within(ceiling).get()
    };
    assert_eq!(need_at(60_000, 58_112), 60_000, "a floor past the ceiling stands, and waits for room");
    assert_eq!(need_at(116_240, 58_112), 116_240, "a floor at the bound is still a floor");
    assert_eq!(need_at(30_000, 58_112), 58_112, "a floor under the ceiling: the bound clamps to the ceiling");
    assert_eq!(need_at(30_000, 262_144), 116_240, "a roomy ceiling: the bound's value");
}

// what this catches (the M5, 2026-11-04): a deliberate start or a turnover within the grant
// measures no shortfall, and must not inflate her need: held turns alone stay an exact size, the
// same median as before the bound existed, and an exact need raises no wish.
#[test]
fn held_turns_alone_stay_an_exact_need_and_raise_no_wish() {
    use crate::inference::planning::window_allocator::Measure;
    let reg = WorkingSetRegistry::new();
    let aris = Uuid::new_v4();
    for t in 0..8u32 {
        reg.record_in_memory(aris, 48_000, u64::from(t));
        reg.record_need_in_memory(aris, NeedSample::Exact(30_000 + t), u64::from(t));
    }
    assert_eq!(need_tokens(&reg.demand_of(aris).expect("recorded")), Some(NeedSample::Exact(30_004)), "the upper median, as before");
    let requirement = &requirements_for(&[aris], &reg)[0];
    assert_eq!(requirement.wish.map(|w| w.get()), Some(48_000), "an exact need leaves her wish where her turns measured it");
    let Measure::Held { need, .. } = requirement.measure else { panic!("a held need: {requirement:?}") };
    assert_eq!(Some(need), std::num::NonZeroU32::new(30_004).map(crate::inference::planning::window_allocator::observed::Observed::Exact), "an exact need, typed as one");
}

// what this catches (the M5, 2026-11-04): a censored sample read as a size. A bound recorded at a
// smaller grant (a newer overflow at a smaller window) must never shrink her need below a larger
// bound still in her ring, and a bound in place of an exact sample of the same size never reads
// lower than that sample would. It falls only as the bound ages out of the ring (both ways).
#[test]
fn a_censored_need_is_never_read_as_an_exact_size() {
    let reg = WorkingSetRegistry::new();
    let aris = Uuid::new_v4();
    reg.record_need_in_memory(aris, NeedSample::AtLeast { at_least: 60_000 }, 1);
    reg.record_need_in_memory(aris, NeedSample::AtLeast { at_least: 30_000 }, 2);
    assert_eq!(
        need_tokens(&reg.demand_of(aris).expect("recorded")),
        Some(NeedSample::AtLeast { at_least: 60_000 }),
        "a smaller, newer bound does not undo the larger one"
    );
    // The same sizes, one as a bound and one as a measurement: the bound never reads lower.
    for (exact, bound) in [(10_000, 5_000), (20_000, 40_000), (40_000, 20_000)] {
        let as_exact = WorkingSetRegistry::new();
        let as_bound = WorkingSetRegistry::new();
        for (r, last) in [(&as_exact, NeedSample::Exact(bound)), (&as_bound, NeedSample::AtLeast { at_least: bound })] {
            r.record_need_in_memory(aris, NeedSample::Exact(exact), 1);
            r.record_need_in_memory(aris, NeedSample::Exact(exact + 1), 2);
            r.record_need_in_memory(aris, last, 3);
        }
        let read = |r: &WorkingSetRegistry| need_tokens(&r.demand_of(aris).expect("recorded")).map(NeedSample::value);
        assert!(read(&as_bound) >= read(&as_exact), "a bound of {bound} beside {exact}: {:?} < {:?}", read(&as_bound), read(&as_exact));
    }
    // Exact turns fill the ring: the old bounds age out and the need falls back to what held.
    for t in 0..RECENT_TURNS as u64 {
        reg.record_need_in_memory(aris, NeedSample::Exact(20_000), 10 + t);
    }
    assert_eq!(need_tokens(&reg.demand_of(aris).expect("recorded")), Some(NeedSample::Exact(20_000)), "the bound aged out");
    // A bound persists as one across a restart; a slot written before bounds existed reads exact.
    let bounded = NeedSample::AtLeast { at_least: 60_000 };
    let back: NeedSample = serde_json::from_str(&serde_json::to_string(&bounded).expect("ser")).expect("de");
    assert_eq!(back, bounded);
    assert_eq!(serde_json::from_str::<NeedSample>("17000").expect("legacy slot"), NeedSample::Exact(17_000));
}

// what this catches (Aris on the M5, ff7d318aa, 2026-11-04 17:47-18:16Z): bounds of 75,911 and
// 71,852 were recorded, but a median over the ring moved only once bounds filled half of it, so
// her grant went 55,672 -> 58,522 and she still turned over on 3 of 4 acts. A bound proves her
// working set exceeded that size: two bounds among fourteen exact samples raise her need to the
// larger bound at once, and it falls back once both age out of the ring.
#[test]
fn two_bounds_among_fourteen_exact_samples_raise_her_need_to_the_larger_at_once() {
    let reg = WorkingSetRegistry::new();
    let aris = Uuid::new_v4();
    for t in 0..14u32 {
        reg.record_need_in_memory(aris, NeedSample::Exact(30_000 + t), u64::from(t));
    }
    reg.record_need_in_memory(aris, NeedSample::AtLeast { at_least: 75_911 }, 14);
    reg.record_need_in_memory(aris, NeedSample::AtLeast { at_least: 71_852 }, 15);
    assert_eq!(need_tokens(&reg.demand_of(aris).expect("recorded")), Some(NeedSample::AtLeast { at_least: 75_911 }), "the larger bound, at once");
    // The ring turns over once: the two bounds were its newest slots, so they age out last.
    for t in 0..RECENT_TURNS as u64 {
        reg.record_need_in_memory(aris, NeedSample::Exact(30_000), 16 + t);
    }
    assert!(need_tokens(&reg.demand_of(aris).expect("recorded")).is_some_and(|need| !need.is_bound()), "both bounds aged out: the exact median again");
}

// what this catches (the M5, 2026-11-07, fe91c2b55: acts cut at max_tokens mid-answer at rooms of
// 853, 288 and 435): a cut answer pushed DOUBLED into a p90 ring of 16 is its largest sample, and
// the p90 of 16 reads the second largest, so one cut left her next room unchanged and only a
// second wasted act grew it. The cut is a bound read by the censored estimator: ONE cut raises the
// next room above what the cut act wrote, and her answer keeps that room inside it (the think's
// budget is the room past her answer, `ActRoom::think_within`).
#[test]
fn one_cut_answer_raises_the_next_room_above_the_cuts_demand() {
    let reg = WorkingSetRegistry::default();
    for t in 0..15u64 {
        reg.record_emission_in_memory(p(5), MeasuredEmission::new(600, 400, EmissionStop::Landed), t);
    }
    let before = ActRoom::of(reg.need_of(p(5)));
    assert_eq!(before.needed(), Some(600), "her landed act: 400 think + 200 answer");
    // One act thinks less and writes a longer call: cut at the room, 300 tokens into its answer.
    let cap = before.needed().expect("measured");
    reg.record_emission_in_memory(p(5), MeasuredEmission::new(cap, 300, EmissionStop::classify(true, true)), 15);
    let need = reg.need_of(p(5)).expect("measured");
    assert_eq!(need.answer_at_least, Some(300), "the cut answer is a bound, raised at once");
    let after = ActRoom::of(Some(need));
    let room = after.needed().expect("measured");
    assert!(room > cap, "one cut must raise the next room above the cut's demand: {room} <= {cap}");
    assert!(room - after.think_within(room).expect("measured") >= 300, "her answer keeps the room the cut proved");
}

// what this catches: the opposite failure, a bound that never lets the room fall. A cut ages out of
// her last 16 acts like any sample, so uncut acts bring her room back to what they measure.
#[test]
fn uncut_acts_bring_the_room_back_down_after_a_cut() {
    let reg = WorkingSetRegistry::default();
    for t in 0..8u64 {
        reg.record_emission_in_memory(p(6), MeasuredEmission::new(600, 400, EmissionStop::Landed), t);
    }
    reg.record_emission_in_memory(p(6), MeasuredEmission::new(1_500, 400, EmissionStop::CutMidAnswer), 8);
    assert_eq!(reg.need_of(p(6)).expect("measured").answer_room(), 2_200, "the median past the cut's bound of 1,100");
    for t in 9..(9 + NEED_SAMPLES as u64) {
        reg.record_emission_in_memory(p(6), MeasuredEmission::new(600, 400, EmissionStop::Landed), t);
    }
    let need = reg.need_of(p(6)).expect("measured");
    assert_eq!((need.answer_at_least, need.act_room()), (None, 600), "the bound aged out: her landed room again");
}

// what this catches (Codex on #6325 at 845bf5128): a turn whose think reached its budget and then
// stopped with no text and no call was a ThinkBudgetHit, and its reasoning entered the cut ring,
// moving her need. Read through ResponseEmission::of and recorded, it leaves both her exact and
// censored histories unchanged, and the hour line still counts a budget hit. An answered budget hit
// and a genuine Length cut keep their classes.
#[test]
fn an_answerless_budget_hit_moves_neither_need_history() {
    use crate::ai::types::FinishReason;
    use crate::cognition::llm_deliberation_faculty::test_support::make_response;
    let reg = WorkingSetRegistry::default();
    for t in 0..4u64 {
        reg.record_emission_in_memory(p(13), MeasuredEmission::new(300, 200, EmissionStop::Landed), t);
    }
    let before = reg.emission_of(p(13)).expect("recorded");
    let mut silent = make_response(FinishReason::Stop, "", None);
    silent.usage.output_tokens = 64;
    silent.reasoning = Some("weighing it".into());
    let read = ResponseEmission::of(&silent, Some(64), 128);
    assert_eq!(read.stop, EmissionStop::Unanswered { at_think_budget: true });
    assert_eq!(read.stop.counted(read.answered, read.reasoned), continuum_vitals::health_ledger::Stop::ThinkBudget);
    reg.record_emission_in_memory(p(13), MeasuredEmission::new(64, read.reasoning_tokens, read.stop), 10);
    let after = reg.emission_of(p(13)).expect("recorded");
    assert_eq!((after.need_turns, after.cut_count), (before.need_turns, before.cut_count), "neither the exact nor the censored history took it");
    assert_eq!((after.reasoning_samples, after.cut_samples), (before.reasoning_samples, before.cut_samples));
    let mut answered = make_response(FinishReason::Stop, "done", None);
    answered.usage.output_tokens = 70;
    answered.reasoning = Some("weighing it ".repeat(10)); // ~67 of 70 tokens by bytes: at the budget
    assert!(matches!(ResponseEmission::of(&answered, Some(64), 128).stop, EmissionStop::ThinkBudgetHit { .. }), "an answered budget hit is still one");
    let mut cut = make_response(FinishReason::Length, "", None);
    cut.usage.output_tokens = 128;
    cut.reasoning = Some("weighing it".into());
    assert_eq!(ResponseEmission::of(&cut, Some(64), 128).stop, EmissionStop::CutMidThought, "a genuine Length cut is still a cut");
}

// what this catches: a cut inside an open tool call read as a cut THOUGHT (no text, so "nothing was
// said"), which records no answer bound and never grows the room for the write. The call is her
// answer: a Length stop carrying a call is `CutMidAnswer`, and the call's arguments are answer
// bytes even when the response carries no mirrored content parts.
#[test]
fn a_cut_inside_an_open_tool_call_is_a_cut_answer() {
    use crate::ai::types::{FinishReason, ToolCall, UnparsedArguments};
    let call = ToolCall {
        id: "call-write".into(),
        name: "code/write".into(),
        input: UnparsedArguments::Cut { raw: "{\"path\":\"src/a.rs\",\"content\":\"pub fn create_accounts(".into() }.into_input(),
    };
    let mut resp = crate::cognition::llm_deliberation_faculty::test_support::make_response(FinishReason::Length, "", Some(vec![call]));
    resp.usage.output_tokens = 900;
    resp.reasoning = Some("I will write the file.".into());
    let read = ResponseEmission::of(&resp, None, 900);
    assert_eq!(read.stop, EmissionStop::CutMidAnswer, "the open call is her answer");
    assert!(read.answered);
    assert!(read.reasoning_tokens < 900, "the call's bytes are answer, not think: {}", read.reasoning_tokens);
}

// what this catches (Codex on #5931): a floor cut by a stale target on the way to admission. Her
// wish 40,000 (target 50,000 with the sent headroom), floor 60,000 and bound 116,240 go through
// requirements_for, the path admission reads: the floor stands past a 58,112 ceiling and waits,
// and her target rises to it.
#[test]
fn a_stale_target_never_cuts_her_floor_on_the_way_to_admission() {
    use crate::inference::planning::window_allocator::Measure;
    let reg = WorkingSetRegistry::new();
    let her = Uuid::new_v4();
    for t in 0..4u64 {
        reg.record_in_memory(her, 40_000, t);
    }
    reg.record_need_in_memory(her, NeedSample::AtLeast { at_least: 116_240 }, 5);
    reg.record_floor_in_memory(her, 60_000, 5);
    let requirement = &requirements_for(&[her], &reg)[0];
    let Measure::Held { need, target } = requirement.measure else { panic!("a held need: {requirement:?}") };
    assert!(target.get() >= 60_000, "her target rises to her floor: {target:?}");
    assert_eq!(need.within(58_112).get(), 60_000, "past the ceiling her floor stands, and waits");
    assert!(need.within(262_144).get() >= 60_000, "under a roomy ceiling, never below her floor");
}

// what this catches (the M5, 2026-11-13 19:36Z, card 8569b03d): a boot that plans for nobody. Before
// the persona registry exists, the residents are the minds this host served most recently, each with
// a turn held here; a mind that only ever wished (a fixture, a departed mind never served) is not one,
// and older minds past the population are not counted.
#[test]
fn a_boot_remembers_its_newest_held_residents_and_nobody_else() {
    let reg = WorkingSetRegistry::new();
    let held_at = |mind: Uuid, demand: u32, at: u64| {
        reg.record_in_memory(mind, demand, at);
        reg.record_need_in_memory(mind, NeedSample::Exact(demand / 2), at);
    };
    let (oldest, older, newest) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    held_at(oldest, 68_000, 1);
    held_at(older, 90_000, 2);
    held_at(newest, 110_000, 3);
    let wished_only = Uuid::new_v4();
    reg.record_in_memory(wished_only, 200_000, 4);
    assert_eq!(reg.remembered_residents(2), vec![newest, older], "the population's newest held residents");
    assert_eq!(reg.remembered_residents(9).len(), 3, "a mind that never held a turn is no resident");
    assert!(requirements_for(&reg.remembered_residents(2), &reg).iter().all(|r| r.measure.target().is_some()), "each remembered resident is a measured requirement");
}
