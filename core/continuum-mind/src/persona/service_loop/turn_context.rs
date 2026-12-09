use super::*;

/// Mark the turn as started on the probe stream and take in the room up to this line.
pub(super) fn announce_turn_start(
    ctx: &HostedPersona,
    trigger: TurnTrigger<'_>,
    opts: &ServeOptions,
) {
    let TurnTrigger {
        msg,
        room,
        admitted_retry,
    } = trigger;
    let turn_room = room.as_uuid();
    continuum_base::probe!(
        class = "persona.turn.start",
        persona = %ctx.identity.agent_name,
        persona_id = %ctx.identity.peer_id.as_uuid(),
        room_id = %turn_room,
        lamport = msg.lamport,
        peer_id = %msg.peer_id,
        text_len = msg.text.len(),
        "turn started"
    );
    // She takes in this room up to this line: her region's view of it drains, so the
    // same line cannot also wake a Perceive turn (EVENT-MIND §1b).
    if !admitted_retry {
        crate::persona::senses::mark_perceived(
            ctx.identity.peer_id.as_uuid(),
            turn_room,
            msg.lamport,
            Some(msg.event_id),
            (opts.now_ms)(),
        );
    }
}

/// Admit the trigger into the persona's hippocampus (the L2 store growing), timing the
/// recall and admission passes. Returns the wake engram: the admitted engram of this
/// message, else the one the retained input already carries.
pub(super) async fn admit_trigger(
    ctx: &HostedPersona,
    trigger: TurnTrigger<'_>,
    roster_names: &std::collections::HashMap<Uuid, String>,
    now_ms: u64,
    phase_timings: &mut PhaseTimings,
    mut wake_engram: Option<Uuid>,
) -> Option<Uuid> {
    let TurnTrigger {
        msg,
        room,
        admitted_retry,
    } = trigger;
    let turn_room = room.as_uuid();
    // 1. Admit the incoming message into the persona's
    //    hippocampus. THIS is the L2 store growing — without
    //    this call, no engram ever forms and recall stays empty
    //    forever (Paige's "memory" reduces to the live airc
    //    window, same as a chatbot). The admission gate runs
    //    deduplication + trust + Algorithm 4 admission scoring
    //    per [[source-drain-is-the-universal-pattern]]; the
    //    persona's continual-learning property starts here.
    //
    //    Lease the brain → admit → release. The recall query
    //    in step 2 reads from admission state populated by THIS
    //    admit. Inference still runs without holding the mutex.
    let inbox_msg = trigger_inbox_message(msg, turn_room, roster_names, now_ms);
    // Rank engrams for the L2→prompt introspection seam, then admit this turn's
    // incoming message as an engram. The recall that actually REACHES the prompt
    // is done inside the WorkspaceCycle's RecallFaculty — this read stays for the
    // Hebbian salience side-effect (Algorithm 4 #165) and the per-engram
    // introspection log ([[observability-is-half-the-architecture]] + Joel's
    // 2026-06-03 "introspect all rag" directive). The ranked Vec is no longer
    // threaded into a per-turn RespondInput (that path is gone); only the side-
    // effects and the admit remain.
    if !admitted_retry {
        let cognition = &ctx.cognition;
        // recall BEFORE admit so the ranking is "what I knew going in" — the
        // current message is the trigger, not recall.
        // Per #195 slice 1: time the L2 retrieval pass.
        let recall_started = std::time::Instant::now();
        let scored = cognition.admission.recall_scored(now_ms, 8);
        phase_timings.recall_ms = recall_started.elapsed().as_millis() as u64;
        for (rank, (engram, salience)) in scored.iter().enumerate() {
            tracing::info!(
                lamport = msg.lamport,
                rank,
                engram_id = %engram.id,
                salience = format!("{:.3}", salience),
                content_chars = engram.content.chars().count(),
                "recall_scored — engram ranked (introspection; RecallFaculty feeds the prompt)"
            );
        }

        // Admit now. Errors here are non-fatal — the cognition turn can still
        // run; the engram just doesn't form. Per [[no-fallbacks-ever]] we surface
        // the failure visibly, not silently.
        // Per #195 slice 1: time the L2 admission write.
        let admit_started = std::time::Instant::now();
        let admit_result = cognition.admission.admit(&inbox_msg, None);
        phase_timings.admit_ms = admit_started.elapsed().as_millis() as u64;
        match &admit_result {
            Err(e) => {
                tracing::warn!(
                    lamport = msg.lamport,
                    error = %e,
                    "admission.admit failed — engram not formed this turn"
                );
            }
            Ok(decision) => {
                // THE ROOT OF THIS TURN'S CAUSAL THREAD (CAUSAL-MEMORY-GRAPH.md §3a).
                // The message that woke her is already becoming an engram here; its id
                // was being discarded. Keeping it lets the turn's first act carry a
                // `CausedBy` edge to what actually caused it, instead of the chain
                // starting mid-air — which is what made "which acts were done for this"
                // unanswerable from the graph.
                //
                // Only an ADMITTED message is a cause. A Drop (dedup) or Quarantine has
                // no engram to point at, and inventing one would be a fabricated link —
                // worse than the honest gap it replaces.
                wake_engram = decision.admitted_engram_id();
                tracing::info!(
                    lamport = msg.lamport,
                    engram_count = cognition.admission.engram_count(),
                    wake_engram = ?wake_engram,
                    "admitted incoming → L2 store"
                );
            }
        }
    }
    wake_engram
}

/// Compose the turn (budget + multi-source RAG composition), then harvest the roster resolution
/// it fetched into the admit-time name memory.
pub(super) async fn compose_turn(
    ctx: &HostedPersona,
    turn_room: Uuid,
    thread: Option<std::sync::Arc<continuum_grounding::room_thread::RoomThread>>,
    now_ms: u64,
    phase_timings: &mut PhaseTimings,
    roster_names: &mut std::collections::HashMap<Uuid, String>,
) -> crate::persona::unified::ComposedTurn {
    // 2. compose_for_turn: the budget + multi-source RAG composition via the
    //    FlexboxRagBudgetAdapter. The brain is shared, never locked: it is wired once at
    //    materialize, so composition, recall and admission run concurrently.
    // Per #195 slice 1: time the RAG flexbox composer.
    let compose_started = std::time::Instant::now();
    let composed = {
        let cognition = &ctx.cognition;
        // Stamp the WHERE axis: this turn is happening INSIDE `turn_room`.
        // Without it every room-scoped source abstains and she perceives no
        // board, no roster, no doctrine, no wall (#331 / #127).
        cognition
            .compose_for_turn(now_ms, Some(turn_room), thread)
            .await
    };
    phase_timings.compose_ms = compose_started.elapsed().as_millis() as u64;
    // Harvest the roster resolution this compose already fetched into the
    // admit-time name memory (see `roster_names` above).
    for (peer, name) in roster_identities(&composed.deliveries) {
        if let Ok(id) = Uuid::parse_str(peer) {
            roster_names.insert(id, name.to_string());
        }
    }
    composed
}

/// What a turn read of her world before it was built, read together: its composed context and
/// what was said in her airc room.
pub(super) struct TurnReads {
    pub(super) composed: crate::persona::unified::ComposedTurn,
    pub(super) said: std::sync::Arc<crate::cognition::room::said::Said>,
}

/// The consolidated burst the WorkspaceCycle reasons over, built where the item metadata
/// is still intact and carrying the wake message's engram as its cause.
pub(super) fn build_turn_burst(
    ctx: &HostedPersona,
    reads: &TurnReads,
    trigger: TurnTrigger<'_>,
    now_ms: u64,
    wake_engram: Option<Uuid>,
) -> crate::cognition::workspace::Burst {
    let TurnReads { composed, said } = reads;
    let TurnTrigger { msg, room, .. } = trigger;
    // The consolidated burst the WorkspaceCycle reasons over — a stream of
    // inbox items WITH their metadata (WHO + WHEN + WHAT), not bare text. A
    // mind needs who-said-what-and-when to follow the thread and avoid
    // repeating itself — "given this RAG, do I have what I need?" (the persona
    // must see its OWN posts too, attributed, or it's a goldfish). WHERE = the
    // room header; the persona's MEMORIES are injected separately by the
    // WorkspaceCycle's RecallFaculty. Other modalities (game moves, etc.) ride
    // the same seam carrying their own metadata. Built here where the item
    // metadata is still intact. (Self-echo is safe: own posts never TRIGGER a
    // turn — the `msg.peer_id == own` filter above — only inform context.)
    // Shared burst truth — the same structured turns the never-stop self-tick
    // uses. Built as `Vec<BurstTurn>` (WHO/WHEN/WHAT + the is_self attribution
    // role assignment turns on), wrapped into a `Burst` carrying both the turns
    // and their text projection. The deliberation faculty reads the turns to
    // assemble role-attributed messages; nothing flattens her own posts into a
    // peer's voice anymore (the identity-bleed/echo root cause).
    // Her NOW rides the burst header (task #125): live turns carry real wall-clock
    // so time is a fact she can perceive; the eval fork passes its own pinned epoch.
    let mut ws_turns = build_workspace_turns(
        &composed.deliveries,
        &ctx.identity.peer_id.to_string(),
        &ctx.identity.agent_name,
        // Anchor the message that woke this turn as the final peer turn —
        // the composed thread's `airc` delivery can lag the wake, and a
        // directed turn that reasons over a stale thread emits an empty
        // completion → Pass (see `TriggerTurn`). `msg.peer_id` resolves to
        // its roster name inside. IncomingMessage does not carry occurrence
        // time; the turn's `now_ms` must not be passed off as the event's time.
        Some(TriggerTurn {
            peer_id: &msg.peer_id.to_string(),
            content: &msg.render_content(),
            occurred_at_ms: 0,
            source: Some(crate::cognition::workspace::TurnSource {
                room: msg.room_id,
                event: msg.event_id,
                lamport: msg.lamport,
            }),
        }),
    );
    // #301 anchor-starvation fix: the in-window escalation counter loses its
    // older evidence to the context squeeze, so ALSO count the echo run over
    // what was said in her airc room (live path only — eval/replay read no
    // room and stay window-derived). The same snapshot rides the burst, so her
    // facts and her world_state read what the anchor read.
    append_ring_anchor_if_starved(&mut ws_turns, &composed.deliveries, said);
    // The line that woke her can be outside the revision she pinned: a backlog of newer lines
    // pushed it out, or her thread never heard it (a rejoin replay). The anchor above still
    // carries it; the thread does not, and says so (Codex on the thread design).
    if !said.thread().holds(msg.event_id) {
        continuum_base::probe!(
            class = "persona.thread.trigger_outside",
            persona = %ctx.identity.agent_name,
            room = %msg.room_id,
            event = %msg.event_id,
            revision = said.thread().revision,
            "the line that woke her is outside the thread revision this turn pinned"
        );
    }
    // Carry the wake message's engram as this burst's cause, so the turn's acts
    // chain back to what triggered them (CAUSAL-MEMORY-GRAPH.md §3a). `None` when
    // the message was deduped/quarantined — an honest gap, never a made-up link.
    crate::cognition::workspace::Burst::from_turns_at(
        // The trigger's room witness: refused at intake if nil (#425).
        room,
        ws_turns,
        Some(now_ms),
        // The arrival that woke this turn IS its cause. A dedup Drop or a
        // Quarantine put nothing in the store, so those fall back to Ambient
        // rather than pointing an edge at an engram that does not exist.
        match wake_engram {
            Some(id) => crate::cognition::workspace::Cause::Stimulus(id),
            None => crate::cognition::workspace::Cause::Ambient,
        },
    )
    .hearing(std::sync::Arc::clone(said))
    .for_turn(composed.turn_id)
}

/// Her thread of `room` as this turn reads it: the revision as it is now, pinned for the whole turn
/// (read without waiting: her thread took in every event before her senses heard it). It is read
/// once, before the turn composes, and handed down as data: her sources render it, her facts and
/// anchor read it, her capture names it. `None`, and named, where she has no thread of the room
/// here: a window she cannot see is an empty one, never an invented one.
pub(super) fn pinned(
    peer: crate::identity::PeerId,
    room: Uuid,
) -> Option<std::sync::Arc<continuum_grounding::room_thread::RoomThread>> {
    let thread = crate::persona::senses::of(peer.as_uuid()).and_then(|senses| senses.thread(room));
    if thread.is_none() {
        continuum_base::probe!(class = "persona.said.unthreaded", peer = %peer, room = %room, "she has no thread of this room here: what was said is empty this turn");
    }
    thread
}

/// What was said in the pinned revision, and which lines are hers.
pub(super) fn said_in(
    peer: crate::identity::PeerId,
    thread: Option<&std::sync::Arc<continuum_grounding::room_thread::RoomThread>>,
) -> std::sync::Arc<crate::cognition::room::said::Said> {
    std::sync::Arc::new(match thread {
        Some(thread) => {
            crate::cognition::room::said::Said::of(std::sync::Arc::clone(thread), peer.as_uuid())
        }
        None => crate::cognition::room::said::Said::default(),
    })
}
