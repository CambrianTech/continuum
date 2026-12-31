use super::*;

pub(super) async fn serve_persona_loop_inner(
    ctx: &HostedPersona,
    conversation: &mut dyn CitizenConversation,
    opts: ServeOptions,
    obligations: crate::persona::obligation::Obligations,
) -> Result<ServeOutcome, String> {
    // PRECONDITION: caller MUST have called `conversation.prime()`
    // before entering this loop. The supervisor's `spawn_persona_service`
    // does this before spawning the task. Direct callers (e.g.
    // integration tests) prime explicitly before calling.
    //
    // Per [[no-fallbacks-ever]]: this loop does NOT prime as a safety
    // net. Calling prime here AND in `spawn_persona_service` would be
    // belt-and-suspenders fallback shape — one place primes, the
    // other relies on the contract. If a caller forgot to prime, the
    // first `next_message` returns a typed `Err("called before prime()")`
    // — fail-loud, not silently-warm.
    let mut high_water = conversation
        .initial_water_mark()
        .await
        .map_err(|e| format!("high_water_mark failed: {e}"))?;
    // Event-id ring for staleness at the loop head (see `wake_backlog::is_stale`).
    let mut seen_ids = crate::cognition::conversation::seen_ids::SeenIds::new(256);
    // Admitted triggers remain owned while capacity is unavailable. New inbox
    // input and Stop stay reachable without replacing an older trigger's custody.
    let mut deferred_input = crate::persona::wake_backlog::PendingInput::for_persona(ctx.identity.peer_id.as_uuid());
    // Its durable half (card 920619c5): each admitted turn is a row until it ends, so the
    // turns the last stop cut are named here, at the start, instead of vanishing. Stop-drain
    // S3: each gets a notice; an untouched one is handed back, one that began an effect never is.
    obligations
        .recover((opts.now_ms)(), &mut deferred_input, |trigger| new_message_attention(ctx, trigger))
        .await;

    // The persona's adapter (`ctx.adapter`) is reached by the
    // cognition layer through the global provider registry — slice
    // 1D / task #161 registers it at supervisor boot so
    // `evaluate_response` finds it by model_id. The loop itself does
    // not invoke inference directly; the workspace cycle owns the
    // agent contract per the cognition pipeline doc.
    let mut outcome = ServeOutcome::default();

    // Her mind wakes her, never a clock (object model 5.7): a message on the wire, or what
    // her senses publish as calling her (a loud room past her dial, her continuation falling
    // due, resuming after a restart). With nothing calling, she rests until something does.
    // Burst fingerprint of the last cycle (message OR self-cycle), so a mind wake
    // over an unchanged world is free. Shared by both paths: a message turn updates
    // it, so the very next self-cycle doesn't re-deliberate the same burst.
    // Roster-name memory for engram attribution: harvested from each turn's
    // composed roster delivery (zero extra I/O — the shared projection already
    // runs per turn), consulted at admit time so her MEMORY records
    // "Joel said…" / "Claude said…", never "peer-7711fe60 said…". First-class
    // peers — humans, outside agents, personas — all resolve through the one
    // roster airc owns ([[airc-native-identity-rooms-security]]). Eventually
    // consistent: a brand-new peer's FIRST message may admit under its short
    // peer tag (honest, never fabricated); every later one is named.
    let mut roster_names: std::collections::HashMap<Uuid, String> =
        std::collections::HashMap::new();

    // While an eval-preemption lease is held, the loop suspends WANDERING, not
    // reachability: self-ticks are skipped (the measured lane keeps its quiet)
    // and inbound directed turns still serve — the guard inside the loop below
    // carries the full rationale. The measuring eval drives cognition DIRECTLY
    // (not through this loop), so a quiet loop never blocks it.
    // [[benchmark-is-a-governor-preemption-lease]]
    // [[first-class-citizens-even-during-benchmarks]]
    // Her mind's wakes (EVENT-MIND §1b, phase 2): taken once her region boots; a timer
    // at her continuation's deadline or the floor of her dial; Perceive wakes wait for
    // their recheck so a line her inbox takes never also starts a self-turn.
    let mut mind = MindWakeState::default();
    // Whether a turn of hers began this iteration: her senses hear when it ends.
    let mut in_turn = false;
    // How her last turn ended: only her own pass is rest.
    let mut turn_end = crate::persona::perception_region::TurnEnd::Went;
    loop {
        if std::mem::take(&mut in_turn) {
            let end = std::mem::replace(&mut turn_end, crate::persona::perception_region::TurnEnd::Went);
            her_turn_ended(ctx.identity.peer_id.as_uuid(), end).await;
        }
        // An interrupted turn that began an effect closes after a completed turn read its notice.
        for answered in deferred_input.take_answered() {
            obligations.close(Some(answered)).await;
        }
        let (wake, pending_before_wake) = await_wake(
            ctx.identity.peer_id.as_uuid(),
            conversation,
            &mut outcome,
            &opts,
            &deferred_input,
            &mut mind,
        )
        .await;
        if matches!(wake, Wake::Idle) {
            continue;
        }
        if let Wake::Mind { why, room } = &wake {
            continuum_base::probe!(
                class = "persona.turn.mind_wake",
                persona = %ctx.identity.agent_name,
                viewer = %ctx.identity.peer_id.as_uuid(),
                retained = ?mind.next_continuation(),
                why = *why,
                room = ?room,
                "her own mind woke her: the turn starts from her perception, not the tick"
            );
        }
        if let LoopStep::Continue = quiesce_gate(&opts, &wake) {
            continue;
        }
        // ADMIT THE TURN, or leave because the node is stopping.
        //
        // Taken the moment a wake is produced, BEFORE the match, because the
        // `Wake::Mind` arm does its self-cycle deliberation INLINE and then `continue`s —
        // it never reaches the code below it. A permit taken after the match would have
        // counted inbound turns and silently missed every self-directed one: turns that have
        // consumed input and written nothing.
        //
        // Held to the end of the loop body, so it is released on EVERY exit path — the
        // `continue` at the end of the mind arm included. A manual decrement would have to
        // be repeated at each of them, and would be missed at the next one added.
        let Some(_turn) = crate::cognition::turn_ingress::admit() else {
            continuum_base::probe!(
                class = "persona.ingress.closed",
                persona = ctx.identity.peer_id.as_uuid().to_string(),
                "turn ingress closed for shutdown — this citizen takes no further turns and leaves her loop"
            );
            break;
        };
        // A message's turn begins only once it is known to start one (below, after resync).
        if matches!(wake, Wake::Mind { .. } | Wake::Retry(_)) {
            her_turn_began(ctx.identity.peer_id.as_uuid()).await;
            in_turn = true;
        }
        let wake_room = match &wake {
            Wake::Mind { room, .. } => *room,
            _ => None,
        };
        let admitted_retry = matches!(&wake, Wake::Retry(_));
        let msg = match wake {
            Wake::Stop => break,
            Wake::Idle => continue,
            Wake::Mind { .. } => {
                deferred_input.take_ready_self(wake_room);
                // Never waited for by a stop: a self-tick consumes no external input (S4b).
                let _self_tick = crate::cognition::turn_ledger::begin_self_tick(ctx.identity.peer_id.as_uuid());
                let momentum = serve_self_tick(
                    ctx,
                    conversation,
                    &opts,
                    wake_room,
                    &mut mind,
                    pending_before_wake,
                    &mut deferred_input,
                )
                .await;
                match momentum {
                    // Her own momentum: a turn that moved her work continues at once.
                    Momentum::Continue(room) => mind.resume(room),
                    // Her own pass is her rest, on her own time as on a message's turn.
                    Momentum::Slept => turn_end = crate::persona::perception_region::TurnEnd::Slept,
                    Momentum::Rest => {}
                }
                continue;
            }
            Wake::Msg(m) | Wake::Retry(m) => {
                if admitted_retry { deferred_input.resume_input(&m); }
                // A line never creates momentum: any momentum she had stays pending through it (the
                // inbox wins the biased select, her `continuing` is untouched). Setting it here gave
                // every inbound event a full turn, a post later filtered as not perceptual included
                // (the M5, 2026-12-01 07:10-07:18Z: Atlas, a 1-2 min turn after each of Aiko's notes).
                m
            }
        };
        let msg = match resync_to_now(
            ctx,
            conversation,
            &mut outcome,
            &mut seen_ids,
            &mut high_water,
            &mut deferred_input,
            admitted_retry,
            msg,
        )
        .await
        {
            Resync::Trigger(msg) => msg,
            Resync::Continue => continue,
            Resync::Break => break,
        };
        // EVENTS BECOME STATE (THE-WHOLE-MIND law 10, Joel 2026-12-01: "we don't give seizures"). A line
        // that names her or comes from a human starts her turn now. Any other line is already in her
        // senses (unread, salience on her strip) and she takes it in at her next turn, which always comes
        // (her own time): a turn per ambient line made four minds a cascade of filler ("Yielding — room
        // quiet", Atlas at 13:51, 13:53 and 13:54Z on the M5).
        if !admitted_retry && !new_message_attention(ctx, &msg).requires_priority() {
            continuum_base::probe!(
                class = "persona.inbound.as_state",
                persona = %ctx.identity.agent_name,
                room = %msg.room_id,
                "an ambient line became state: she takes it in at her next turn"
            );
            continue;
        }
        if !admitted_retry {
            her_turn_began(ctx.identity.peer_id.as_uuid()).await;
            in_turn = true;
        }

        // A.6 — the turn's room is the room the trigger message ARRIVED in
        // (transport-stamped, authoritative), not the identity's ambient
        // default. Nil only from sources that predate room stamping
        // (scripted/test conversations) → ambient default. This is what lets
        // an operator's CLI publish wake a turn that can actually SEE the
        // room's board/kanban/roster instead of a nil-room ghost context.
        let room = match crate::identity::ActivityRoom::from_uuid(if msg.room_id.is_nil() {
            ctx.identity.default_room
        } else {
            msg.room_id
        }) {
            Ok(room) => room,
            // Both the arrival room and her home are nil: there is no room to turn in.
            // Refused here, before anything is admitted, so no step downstream can meet
            // a roomless turn (#425).
            Err(refused) => {
                continuum_base::probe!(
                    class = "persona.turn.roomless",
                    persona = %ctx.identity.agent_name,
                    lamport = msg.lamport,
                    error = %refused,
                    "trigger arrived with no room and her home room is nil; turn refused, never run roomless"
                );
                continue;
            }
        };
        let turn_room = room.as_uuid();
        let trigger = TurnTrigger {
            msg: &msg,
            room,
            admitted_retry,
        };

        // Per-turn latency clock starts AFTER the filters above —
        // we measure the substrate's per-reply cost (RAG + inference
        // + say), not the wall-clock that includes pre-watermark or
        // self-loop filtering. Monotonic `Instant` so the metric is
        // immune to wall-clock skew. Per [[init-once-handle-then-lease-zero-copy-refs]]
        // the metric is what verifies the doctrine actually shaved
        // the round-trip the doctrine claims to shave.
        if !admitted_retry && msg.work.is_none() {
            deferred_input.payload_changed(&msg);
        }
        let turn_started = std::time::Instant::now();
        // Per #195 slice 1: per-phase decomposition. Each successful
        // reply records all five phases into the matching
        // ServeOutcome aggregates after `say` succeeds. The
        // continue-on-error arms above this line don't touch
        // phase_timings, so phase aggregates stay consistent with
        // `turn_latency` (sample-set identical).
        let mut phase_timings = PhaseTimings::default();

        // RTOS-debugger breakpoint: turn entry at the service-loop
        // level. Pair with `persona.turn.spoke` /
        // `persona.turn.silent` / `persona.turn.error` (same lamport)
        // for the complete per-turn record. This one names the
        // airc-boundary turn.
        // Cognition pulse: this stamp is what EARNS her claim renewals
        // (cognition_pulse.rs) — a turn starting, even one that later defers
        // on serving pressure, is proof she is working her holds.
        crate::persona::cognition_pulse::touch(
            ctx.identity.peer_id.as_uuid(),
            EpochMs::now().millis(), // pre-1970 reads 0: a pre-epoch clock reads 0
        );
        // Held for the turn's lifetime: every exit below (`continue` on silence or
        // error, the spoke tail) drops it, which ends the turn on the admission ledger
        // — the in-flight mark the placement switch honours (a move lands between
        // turns only) and the measured turn shape it derives her cooldown from.
        let turn_in_flight = crate::cognition::turn_ledger::begin_turn(
            ctx.identity.peer_id.as_uuid(),
            EpochMs::now().millis(),
        );
        announce_turn_start(ctx, trigger, &opts);

        // ===========================================================
        // The brain services the turn through the WorkspaceCycle:
        // admit → build_workspace_turns → Burst → workspace cycle
        // (RecallFaculty feeds the prompt, deliberation decides,
        // act→observe drives to settle). That is the live path below.
        //
        // See docs/architecture/PERSONA-COGNITION-PIPELINE.md for the
        // full pipeline.
        //
        // NOT a `will_respond + response_text` chatbot contract. NOT
        // a parallel rag_inspect bypass. The verbs in `cognition/`
        // do the work; this loop is the wire driver per
        // [[no-if-statements-use-llms-for-cognition]] +
        // [[no-fallbacks-ever]].
        let now_ms = (opts.now_ms)();

        // The engram of the message that woke this turn — the root its acts chain back
        // to. Written at admission and read at burst assembly, two blocks apart.
        let wake_engram = admit_trigger(
            ctx,
            trigger,
            &roster_names,
            now_ms,
            &mut phase_timings,
            admitted_retry
                .then(|| deferred_input.wake_engram_for(&msg))
                .flatten(),
        )
        .await;
        // Recorded BEFORE the turn can mark its trigger read (the read receipt of its sent
        // prompt): from here until the turn ends, a stop that cuts it leaves this row behind.
        // A retry reconciles the id its first attempt minted (confirmed or not); only a new input
        // mints one. Only a CONFIRMED row lets the turn run (stop-drain S2): an unknown row could be
        // re-run by a later start after this turn acted. Unconfirmed, the input is retained WITH its
        // candidate id (Codex on #5492: a create may have committed unseen), and the turn stops
        // here, before any prompt could mark the trigger read.
        let candidate = admitted_retry.then(|| deferred_input.obligation_for(&msg)).flatten();
        let obligation = match obligations.admit(turn_room, &msg, wake_engram, now_ms, candidate).await {
            crate::persona::obligation::Admission::Confirmed(turn) => {
                // Durable from here: a stop that cuts this turn hands it back to the next
                // start, so the stop no longer waits for it (stop-drain S4).
                turn_in_flight.confirm();
                turn
            }
            crate::persona::obligation::Admission::Unconfirmed(candidate) => {
                deferred_input.settle(
                    &msg,
                    wake_engram,
                    new_message_attention(ctx, &msg),
                    &crate::cognition::act_observe::SettleStep::DeferredBeforeDispatch,
                );
                if !deferred_input.keep_obligation(&msg, Some(candidate)) {
                    // Not retained (ambient input keeps its re-perception policy): a row that
                    // committed unseen must not outlive it, so close it best-effort.
                    obligations.close(Some(candidate)).await;
                }
                continue;
            }
        };
        // This turn's pre-effect mark, carried in its burst and to its reply: built from its
        // confirmed obligation, dropped with the turn.
        let effects = obligations.gate_for(obligation);
        // 2. Compose the turn's RAG context (budget + multi-source composition); inference
        //    runs WITHOUT holding the cognition mutex.
        //    First what was said in her room: her thread of it, pinned for this turn, so the
        //    context renders the same revision her facts, anchor and capture read.
        let thread = pinned(ctx.identity.peer_id, turn_room);
        let said = said_in(ctx.identity.peer_id, thread.as_ref());
        let composed = compose_turn(ctx, turn_room, thread, now_ms, &mut phase_timings, &mut roster_names).await;
        let reads = TurnReads { composed, said };
        let workspace_burst = build_turn_burst(ctx, &reads, trigger, now_ms, wake_engram).with_effects(Some(effects.clone()));
        // Room-doctrine grounding (the [Room operating doctrine] block) now reaches
        // the prompt via the WorkspaceCycle's RagSourceFaculty bridge (task #12), as
        // does the room roster — not threaded through a per-turn RespondInput. The
        // brain owns its own grounding. ([[rag-source-faculty-convergence]])

        // 3. Run the cognition cycle. The persona may speak or stay
        //    silent — both are first-class outcomes per the
        //    PersonaResponse contract.
        // Per #195 slice 1: time the LLM bulk — typically the
        // dominant cost and the primary target of subsequent
        // optimization slices.
        //
        // Wrapped in `time_probe!` so every persona turn emits a
        // dedicated `class = "timing", seam = "persona.respond"` event
        // to the JsonlProbeFileSink. Operators tailing the JSONL get
        // per-turn latency on the canonical timing channel — pair with
        // the per-stage `persona.response.*` probes inside the cycle
        // for a full breakdown by seam. Doctrine
        // `[[jtag-probes-are-rtos-debugger]]`: every meaningful seam
        // should emit timing on the same wire so multi-persona
        // optimization campaigns work from one probe stream.
        // === GATING CUTOVER (task #9): the decision AND the response now come
        // from the persona's WorkspaceCycle (the brain) — NOT the heuristic
        // calculate_priority / fast_path_decision_core path. We resolve the
        // per-persona cycle (registered at spawn), run it over the consolidated
        // burst, and take its `Decision` as the turn. The model judges whether to
        // speak; Rust no longer gates cognition ([[no-rust-gates-around-cognition]]).
        // No cycle registered ⇒ a spawn wiring bug ⇒ fail loud, no legacy respond()
        // fallback ([[fallbacks-are-illegal-fail-loud]]).
        //
        // The burst INCLUDES the persona's OWN prior posts, ATTRIBUTED by name — a
        // mind must see what IT said to follow context and avoid repeating itself.
        // The self-talk loop is prevented upstream, not by hiding own posts: a
        // persona's own message never TRIGGERS a turn (the `msg.peer_id == own`
        // filter above), so including own posts purely as read-context is safe.
        let spoken = match run_turn_cycle(
            ctx,
            conversation,
            &mut outcome,
            &mut deferred_input,
            &mut phase_timings,
            trigger,
            CycleInput {
                mind: &mut mind,
                workspace_burst,
                wake_engram,
            },
        )
        .await
        {
            CycleVerdict::Spoke(spoken) => spoken,
            verdict @ (CycleVerdict::Skip | CycleVerdict::Slept) => {
                if matches!(verdict, CycleVerdict::Slept) {
                    turn_end = crate::persona::perception_region::TurnEnd::Slept;
                }
                // A refused or deferred input is still owed: PendingInput retains it for a
                // retry, so its row stays open with it (Codex on #5480). Only a finished
                // skip closes.
                if !deferred_input.keep_obligation(&msg, Some(obligation)) {
                    obligations.close(Some(obligation)).await;
                }
                continue;
            }
        };
        let speech = finish_spoken_turn(
            ctx,
            conversation,
            &mut outcome,
            trigger,
            spoken,
            phase_timings,
            turn_started,
            &effects,
        )
        .await;
        // A refused reply mark recorded nothing and posted nothing: the row stays open.
        if matches!(speech, SpeechMark::Done) {
            obligations.close(Some(obligation)).await;
        }
    }

    deferred_input.stop();
    Ok(outcome)
}
