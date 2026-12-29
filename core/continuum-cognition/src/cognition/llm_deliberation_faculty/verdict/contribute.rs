use super::*;

impl LlmDeliberationFaculty {
    pub(in super::super) async fn contribute_with_receipts(
        &self,
        ws: &Workspace,
        receipts: &mut Vec<crate::ai::provenance::GenerationReceipt>,
    ) -> Option<Contribution> {
        // ONE atomic snapshot of the model binding for the whole turn — the
        // adapter we generate through, the model we request, and the served window
        // we size the prompt to all come from the same {adapter, model, window}
        // triple, so a re-home (`serving/pin` / grid failover) landing mid-turn can
        // never tear them apart. `load_full` (owned `Arc`) is held across the
        // `.await` below; a swap that happens after this load takes effect on the
        // NEXT turn. See [`ModelBinding`].
        let loaded = self.binding.load_full();
        let readiness_at = |window: u32| crate::cognition::workspace::CapacityReadiness::new(self.persona_id, self.binding.clone(), loaded.clone(), window);
        // Before anything is held for this act. Genes run only where this node's engine serves her: elsewhere there are none.
        if let Some(why) = self.genome.why_unread().filter(|_| loaded.adapter.serves_on_shared_pool()) {
            return Some(Contribution::genes_unread_refused(why).with_capacity_readiness(Arc::new(readiness_at(loaded.context_window).with_genes())));
        }
        // Repair a cold remote route before sampling its window or building the
        // prompt. The same act then acquires its selected home lane's admission;
        // no remote-sized request is replayed on a smaller local window.
        loaded.adapter.prepare_generation().await;
        // RESTORE-AHEAD (compression-ladder rung 1): tell the serving adapter
        // this page generates NEXT, so her KV page pages in DURING the
        // prompt assembly below instead of racing the turn at pin time. Fire-
        // and-forget; the pin-time path stays the backstop; no page (a nil id, or
        // a fork in no room) warms nothing.
        if let Some(page) = self.page(ws.room_id) {
            loaded.adapter.warm_ahead(page);
        }
        // Size this turn's {prompt + reply reserve} to the LIVE served per-slot window —
        // in BOTH directions. If the lane relaunched SMALLER than this persona's spawn-time
        // pin, a prompt over the slot overflows `llama_decode` → 500 "Compute error" that
        // POISONS the slot for every later request (#175, the wedge storm). If the lane grew
        // LARGER (a cold-boot 4096 slot that the daemon re-computed to 16128 once warm), she
        // must budget against what she actually has, not stay clamped at the stale cold value
        // (glass-boxed 2026-07-19: recall + tools squeezed into 25% of the real window; it was
        // even mis-triggering the tool-surface shrink). Both the prompt budget (`prompt_view`)
        // and the completion reserve (`build_request`) derive from THIS one
        // `binding.context_window`, so both estimates respect the observed capacity.
        // This is not a tokenizer count or a lease against a later lane resize.
        // A 0/not-ready snapshot (mid-relaunch) leaves the
        // provisioned window; the next ready tick re-reads. Model + adapter stay the same atomic
        // triple. [[fallbacks-are-illegal-fail-loud]] [[never-thrash-sticky-hysteresis-on-every-lane]]
        // Retain the capacity observation that precedes assembly. Sampling again
        // after an await could mistake newly grown capacity for the refused one.
        // Her window, from the one determiner (card de7bb6e8). On the shared pool it is her grant. An
        // ungranted mind is measured first (her view records her wish, never submitted), then waits for the
        // first grants evaluation after it: granted, she decides again; not, her turn defers with its reason.
        // Her window, decided and (a grant) HELD for this act (`decide_and_hold`): a seat being reclaimed
        // or moved before the hold is waited for within her turn, never a failed turn (card d50e8e66).
        let (decided, mut act_hold) = match crate::cognition::admission_clock::stage("deliberation.window_grant", crate::capacity::mind_window::decide_and_hold(
            self.persona_id,
            || crate::capacity::mind_window::mind_window(self.persona_id, loaded.adapter.as_ref(), loaded.context_window),
            || {
                continuum_base::probe!(
                    class = "delib.window.ungranted",
                    persona = %self.persona_name,
                    "no grant on the shared pool yet: measuring her view, then waiting for one"
                );
                // Her wish priced at HER measured density, not the default: a default under-asks by her
                // excess and the grant she then waits for is too small (Fable's audit, 2026-11-09).
                let (_, calibration) = self.prompt_fit(&loaded);
                let _measured = self.prompt_view_with_visual_feedback(ws, loaded.context_window, calibration, None);
            },
            crate::capacity::mind_window::evaluation_after,
        ))
        .await
        {
            Ok(decided) => decided,
            // Structural: this process publishes no grants, so her window on the shared pool can never be decided here.
            // Never a timer or a give-up: an ungranted mind waits inside `decide_and_hold` until she is granted.
            Err(refused) => {
                continuum_base::probe!(
                    class = "delib.window.refused",
                    persona = %self.persona_name,
                    reason = %refused,
                    "no grants are published in this process: her window cannot be decided here"
                );
                return Some(Contribution::deliberation_fault(refused.to_string())); // cold: a deliberation fault ends the act
            }
        };
        let decided_window = decided.tokens();
        let mut rendered_lease = act_hold.as_ref().map(crate::capacity::window_grant::ActHold::lease);
        let capacity_readiness = Arc::new(readiness_at(decided_window));
        let binding = {
            // ONE live source, no clamp. The window this turn budgets to is the live
            // served window of the lane THIS persona is actually on — and the ADAPTER
            // that owns that lane reports it (`live_served_window`), so cognition never
            // reaches for a GLOBAL serving snapshot that might describe a DIFFERENT
            // server. A shared-gateway persona gets the gateway's current slot (tracked
            // up AND down through a relaunch); a dedicated eval fork keeps its own pinned
            // /props window (its adapter returns `None` → the binding window stands).
            // The prompt is BUILT to this at assembly — never generated large then
            // truncated. [[budget-at-assembly-never-clamp-the-prompt]]
            // [[no-hardcoded-context-numbers-derive-from-the-live-window]]
            let effective = capacity_readiness.observed_window();
            // Preserve KV stability through small GROWTH fluctuations. Every
            // reduction is authoritative immediately: reply reserve is requested
            // output, not spare capacity that can absorb a smaller served window.
            // The existing quantized history eviction still controls prefix churn.
            // A grant is exact (one owner decided it); only a lane's own report keeps a growth deadband.
            let deadband = match decided {
                crate::capacity::mind_window::Decided::Granted(_) => 0,
                _ => loaded.context_window / 8,
            };
            let adopt = effective < loaded.context_window
                || effective.saturating_sub(loaded.context_window) > deadband;
            if !adopt {
                if effective != loaded.context_window {
                    continuum_base::probe!(
                        class = "delib.window.held",
                        binding = loaded.context_window,
                        served = effective,
                        "small live capacity growth — retaining the smaller binding for KV stability"
                    );
                }
                loaded
            } else {
                tracing::info!(
                    persona = %self.persona_name,
                    binding = loaded.context_window,
                    served = effective,
                    probe_class = "delib.window.live",
                    "sized this turn to the lane's LIVE served window (adapter-reported, \
                     one source, no clamp)"
                );
                // PERSIST the reconciliation (2026-08-24, the 17% mind): this
                // adoption was turn-LOCAL, so `model_loadout()` — the source every
                // OTHER window consumer reads (working-memory ring/trail/archive
                // budgets in apply.rs) — kept serving the stale spawn pin forever.
                // Measured on round 706215f4: binding 28,672 vs served 166,400 —
                // her result tails clipped to 896 chars on a 166k lane, and the
                // re-read loops that shredded her memory were visible in her own
                // trail ("I've been going in circles").
                //
                // This observation belongs to the EXACT loaded binding. An RCU
                // retry against a newer route would attach the old adapter's
                // capacity to a different model, or replace a newer observation.
                // Publish once only if that snapshot still owns the handle. A
                // losing turn keeps its original route locally; the next turn
                // reads the winning binding and samples that adapter afresh.
                let reconciled = Arc::new(ModelBinding {
                    adapter: std::sync::Arc::clone(&loaded.adapter),
                    model: loaded.model.clone(),
                    context_window: effective,
                });
                // ONE WRITER PER BINDING (Cormac on #5752): a mind on the shared pool is bound by the
                // re-home reconciler from her grant, so the turn uses the decided window and writes
                // nothing; a remote lane's report has no other writer, so the turn persists it.
                if let crate::capacity::mind_window::Decided::Lane(_) = decided {
                    let _ = self
                        .binding
                        .compare_and_swap(&loaded, Arc::clone(&reconciled));
                }
                reconciled
            }
        };
        let (mut fit_window, mut calibration) = self.prompt_fit(&binding);
        let capacity_readiness = Arc::new(
            capacity_readiness.as_ref().clone().with_fit_window(fit_window),
        );
        let mut camera = match ws.stimulus_camera() {
            Ok(choice) => choice,
            Err(error) => return Some(Contribution::deliberation_fault(error.to_string())), // cold: a fault ends this deliberation
        };
        let visual = match self.active_visual_feedback(&binding).await {
            Ok(visual) => visual,
            Err(error) => return Some(Contribution::deliberation_fault(error)),
        };
        let mut rejected_prompt_tokens = None;
        let mut rejected_measured_tokens = None;
        let mut request_template: Option<TextGenerationRequest> = None;
        // Her destination refused the tail her learned head promised: rebuilt once on the
        // activity's own surface, so she is never offered a verb she cannot call.
        let mut tail_refused = false;
        // her act follows her last generated turn until the engine says her stream moved (`generated_turn.rs`)
        let mut following = true;
        // Her newest result was refit once at a refusal's measured density
        // (`verdict/newest_refit.rs`): a second refusal parks, never resends.
        let mut newest_refit_sent = false;
        let mut view =
            self.prompt_view_with_visual_feedback(ws, fit_window, calibration, visual.as_ref());
        let mut gen_await_ms = 0u64;
        // The allowance the request actually carried (set where it is built, read at the seam).
        let mut sent_allowance: Option<u32> = None;
        // The think's bound the act request carried (`act_room.rs`): the classifier reads the same one.
        let mut sent_reasoning_budget: Option<u32>;
        let kind = self.turn_kind(ws);
        // An act's cap follows its prompt's room, so a refusal its reserve would have passed is
        // re-sent at the engine's measured prompt, with the same view (never a refit of her view),
        // each time the engine's count rises: the count is bounded by the window, so this ends, and
        // an act whose reply still fits is never given up after one try.
        let mut room_resized_at: Option<u32> = None;
        // Re-rendered once against a grant that moved between render and dispatch.
        let mut grant_rerendered = false;
        // Re-rendered once at the engine's measured price when a refit had no tail left to trim.
        let mut view_rerendered_at_measured_price = false;
        // Correct only frozen admitted input, consuming a finite optional unit on
        // every retry. Exact measured progress is required too. No accepted cognition
        // is replayed, and no working-memory or RAG source is re-read or refilled.
        let mut attempt: Option<crate::ai::fresh_provenance::Attempt> = None;
        let (view, resp) = loop {
            // The one budget broke (`prompt/budget.rs` probed each claim): never sent.
            if let Some(fault) = &view.budget_fault {
                return Some(Contribution::deliberation_fault(fault.clone()));
            }
            // Her measured output need does not fit: never sent, parked on her window's readiness.
            if let Some(short) = view.output_shortfall {
                return Some(self.output_room_refused(short, Arc::new(capacity_readiness.as_ref().clone().with_fit_window(fit_window)))); // cold: a capacity refusal ends the act unsent
            }
            if let Some(error) = view.capacity_error {
                return Some(self.capacity_short(error, capacity_readiness.clone())); // cold: a capacity refusal ends the act unsent
            }
            // FAIL LOUD, never a blank mind (companion to the `delib.prompt.empty`
            // probe in the fitter): a view with NO conversation from a room that HAS
            // turns means the budget arithmetic starved the prompt. Skipping the turn
            // is safe (the room's messages stay queued; next tick re-perceives) —
            // deliberating on a blank prompt is not: that is exactly how every persona
            // greeting-looped for an hour on 2026-07-30 while looking "alive".
            if view
                .messages
                .iter()
                .all(|m| m.content_text().trim().is_empty())
                && !ws.turns.is_empty()
            {
                tracing::error!(
                    persona = %self.persona_name,
                    window = fit_window,
                    room_turns = ws.turns.len(),
                    probe_class = "delib.prompt.starved",
                    "prompt fit produced an EMPTY conversation from a non-empty room — \
                     skipping this turn rather than deliberating blind"
                );
                return None;
            }
            // This view's cap ([`request_allowance`]): a pass's grant, an act's window room after
            // the prompt at its input's price: a refusal's count for the same input, fresh for a changed one.
            let measured = self.working_set.as_ref().and_then(|reg| reg.need_or_pooled(self.persona_id)).is_some();
            let allowance = match request_allowance(
                kind,
                measured,
                view.completion_reserve,
                fit_window,
                calibration.for_input(view.input_identity).charge(view.estimated_prompt_tokens),
            ) {
                Ok(allowance) => allowance,
                // The room is below the reply's grant: never sent past a bound (`act_room.rs`).
                Err(short) => {
                    return Some(self.room_short_refused(short, capacity_readiness.as_ref().clone().with_fit_window(fit_window))) // cold: a capacity refusal ends the act unsent
                }
            };
            // SINGLE SHOT: one accepted generation → one verdict. A strictly
            // shrinking corrective admission replay follows a typed refusal; no
            // provider text or tool action has been accepted at that point.
            // This faculty does not run an internal agent loop. If the model chooses to act, that is a
            // `Decision::Act` verdict; the ORGANISM (the act→observe driver,
            // `super::act_observe`) executes the calls, admits the result as memory,
            // and re-perceives at the next tick. "Done" is the workspace SETTLING into
            // Speak/Pass across ticks — never a counter in here. See
            // docs/cognition/ACTING-ORGANISM.md §3.3.
            //
            // The thread is now ROLE-ATTRIBUTED (own posts → assistant, peers → user)
            // built from the workspace's structured turns, not one flat `user` blob —
            // the structured-turns refactor that fixes the echo loop.
            // A verb not on her native surface still DISPATCHES: `act_observe` resolves any
            // call by name, and the system prompt's menu plus `commands/help` reach it.
            // The view retains the tool level bought by the shared allocation for this epoch.
            // Send that same selection so accounting, wire bytes and prefix reuse agree.
            let mut request = match &request_template {
                Some(template) => template.clone(),
                None => {
                    // What her view's allocation bought, at its levels; a server that refuses `tail_tools`
                    // gets the same head without the verbs that would have ridden the tail.
                    let mut selected = view.tools.clone();
                    if tail_refused {
                        selected.tail.clear();
                    }
                    // Verbs she loaded into the tail ride beside the head, callable natively.
                    let tail = std::mem::take(&mut selected.tail);
                    // The request points at the same shared schemas: no copy (card 9cf06ade).
                    let tools = selected.specs;

                    let request = self.build_request_within(
                        &binding,
                        allowance,
                        Vec::new(), // the template holds no messages: each attempt gets hers below
                        tools,
                        view.system.clone(),
                        {
                            // Turn-boundary hygiene: peer-name stops (#150, don't speak AS
                            // teammates) + reserved-marker stops (#158, don't fabricate
                            // [action]/[recall] receipts). Combined into one stop list.
                            let mut stops = super::super::super::deliberation_budget::peer_stop_sequences(&ws.turns);
                            stops.extend(super::super::super::deliberation_budget::reserved_marker_stop_sequences());
                            (!stops.is_empty()).then_some(stops)
                        },
                        // The stream her act continues is her activity's (`mind_room::Stream::of`): her view is kept
                        // by activity, so the engine holds each activity's prompt whole. The wake room named a stream
                        // her view was not on whenever she worked a card of another room (the M5, 2026-12-25
                        // 01:24-04:20Z: 34 of 184 acts).
                        Some(ws.activity_room_id),
                        kind,
                    );

                    let mut template = request;
                    template.tail_tools = (!tail.is_empty()).then_some(tail);
                    request_template.insert(template).clone()
                }
            };
            // Each attempt is its own generation: the template's id is not reused by a refit, whose capture, mark and
            // receipt are its own.
            request.request_id = crate::ai::RequestId::mint();
            request.messages = view.messages.clone();
            // Her camera views for this fit: bound beside the request, never inside it.
            let mut frames = None;
            if let Some(choice) = camera {
                let Some(at) = view.refit.stimulus_index(&request.messages) else {
                    return Some(Contribution::deliberation_fault("camera stimulus absent from fitted request"));
                };
                match continuum_engine::inference::llamacpp_adapter::frames::FrameInputs::attach_camera(&mut request, choice.camera(), at) {
                    Ok(bound) => frames = Some(bound),
                    Err(error) => return Some(Contribution::deliberation_fault(error.to_string())), // cold: a fault ends this deliberation
                }
                // Join each fitted attempt to its actual root, independently of the
                // frame generation selected at acquisition. No prompt text is logged.
                if let Some(root) = ws.stimulus_index().and_then(|index| ws.turns.get(index)) {
                    continuum_base::probe!(class="mind.sight.fitted", request=%request.request_id,
                        room=%ws.activity_room_id, event=?root.source.map(|s| s.event), notice=?root.notice,
                        slot=at as u64, "a camera selection survived this fit");
                }
            }
            // Where her next act stops matching THIS prompt: the engine checkpoints there and her
            // page keeps it, so the next act resumes past everything she already read.
            request.view_messages = view.resumes_at();
            // Where her next start stops matching: her checkpoint for an act that resumes after a turnover.
            request.settled_messages = view.settled_at();
            // What this prompt shows her for the first time, by message: the engine tells her new tokens from her
            // history laid down again, whatever it resumes her from.
            request.shown = self.view_shown(crate::cognition::context_streams::activity::of_step(ws), &view);
            // Where its fresh prefill comes from: this try of her act, and the cache decision the prompt carries.
            let tried = crate::ai::fresh_provenance::Attempt::after(attempt, request.request_id);
            attempt = Some(tried);
            let activity = crate::cognition::context_streams::activity::of_step(ws);
            request.fresh = Some(crate::ai::fresh_provenance::FreshProvenance { activity, attempt: tried, decided: self.view_decided(activity, &view), attributed: self.view_attributed(activity, &view) });
            // Each act's seams as cognition sends them, so a missing one names its cause per act: no view laid (`view_len`
            // 0), or a view whose settled front is 0 (`settled_len`).
            let hands = super::super::prompt::surface_receipt::Carried::of(&mut self.hands_seen.lock(), &request);
            continuum_base::probe!(class = "delib.prompt.seams", request = %request.request_id, persona = ?request.persona_id,
                messages = request.messages.len() as u64, view_messages = ?request.view_messages, settled_messages = ?request.settled_messages,
                view_len = view.refit.view_len as u64, settled_len = view.refit.settled_len as u64,
                shown_epoch = ?request.shown.as_ref().map(|shown| shown.epoch), shown_new = ?request.shown.as_ref().map(|shown| shown.new.len()),
                shown_uncovered = ?request.shown.as_ref().map(|shown| shown.uncovered),
                hands = ?hands.set, hands_head = hands.head as u64, hands_tail = hands.tail as u64, hands_spelled = ?hands.spelled, head = ?view.pending_tools.as_ref().map(|head| head.how()),
                activity = %activity.0, first_request = %tried.first, attempt = tried.ordinal, decided = ?request.fresh.as_ref().and_then(|fresh| fresh.decided.as_ref()),
                attributed = ?request.fresh.as_ref().and_then(|fresh| fresh.attributed.as_ref()).map(continuum_context::view::Attributed::counts),
                "the seams this act's prompt carries");
            // The allowance belongs to THIS view, refreshed on every refit: the template
            // is built once, and a template's `max_tokens` from an earlier plan would
            // bound the reply to a window the prompt no longer leaves.
            request.max_tokens = Some(allowance);
            let (terms, output_room) = self.dispatch_terms(kind, &view, calibration, (fit_window, rendered_lease), &request);
            let written_under = super::super::generated_turn::surface(&request);
            let terms = if following && frames.is_none() { self.follow_generated(crate::cognition::context_streams::activity::of_step(ws), binding.adapter.capabilities().follows_generation(), &mut request, terms) } else { terms };
            sent_reasoning_budget = terms.think.budget().map(|think| think.0);
            let allocation = view.allocation.clone().map(|allocation| crate::ai::provenance::AllocationReceipt { output_room, ..allocation });
            let estimated_prompt_tokens = view.estimated_prompt_tokens;
            if rejected_prompt_tokens.is_some_and(|previous| estimated_prompt_tokens >= previous) {
                return Some(Contribution::deliberation_fault(
                    "provider rejected the prompt; required input cannot be reduced further within this capacity",
                ));
            }
            let started = std::time::Instant::now();
            // THE ALLOWANCE THE REQUEST ACTUALLY CARRIED (Cormac on #4409): the reasoning
            // budget was derived from this max_tokens, not from the reserve — they differ
            // whenever her need is measured below the reserve — so the classifier at the
            // seam must read the same number, or a real budget-hit reads as Landed.
            // A rebuilt request with no max_tokens keeps the last one sent (the read of the
            // previous value is also what keeps the initializer honest).
            sent_allowance = request.max_tokens.or(sent_allowance);
            let expected = self.expected_occupancy(&binding, view.fresh_tokens);
            request.turn_bound = self.turn_bound(expected);
            let activity = crate::cognition::context_streams::activity::of_step(ws);
            self.view_offered(activity, &mut view);
            let result = self
                .generate_for_workspace(ws, &binding, fit_window, request, terms, super::super::request::Planned { allocation, expected, hers: &view.refit.hers, fitted: view.messages.len(), frames }, receipts)
                .await?;
            gen_await_ms = gen_await_ms.saturating_add(started.elapsed().as_millis() as u64);
            // refused before the engine held any of it: her next render judges her tail afresh. Any other failure
            // may have been prefilled, so her tail stays offered and her next act extends it.
            if let Err(
                crate::ai::inference_error::InferenceError::ContextExceeded { .. }
                | crate::ai::inference_error::InferenceError::GrantChanged { .. }
                | crate::ai::inference_error::InferenceError::AdmissionUncounted { .. }
                | crate::ai::inference_error::InferenceError::ContinuationLost(_)
                | crate::ai::inference_error::InferenceError::TailToolsUnreachable { .. },
            ) = &result
            {
                self.view_withdrawn(activity);
            }
            match result {
                Err(crate::ai::inference_error::InferenceError::ContextExceeded {
                    requested,
                    available,
                }) => {
                    // Behind the engine's exact count the refusal's count IS this prompt's price
                    // (a dense input after prose samples is priced at it, once); without it a
                    // refusal only ever raises the price.
                    let observed = match calibration.admission {
                        crate::ai::provenance::PromptAdmission::EngineCounted => {
                            PromptCalibration::counted(estimated_prompt_tokens, requested, view.input_identity)
                        }
                        crate::ai::provenance::PromptAdmission::Estimated => {
                            PromptCalibration::observed(estimated_prompt_tokens, requested, Some(view.input_identity))
                        }
                    };
                    let Some(observed) = observed else {
                        return Some(Contribution::deliberation_fault(
                            "provider capacity refusal lacked a positive request/token measurement",
                        ));
                    };
                    calibration = observed;
                    fit_window = fit_window.min(available);
                    // Retain only measured density, not a fixed token surcharge.
                    // The next tick prices its own input before submitting. A
                    // different adapter/model/window cannot inherit this record.
                    self.prompt_feedback.store(Some(Arc::new(PromptFeedback {
                        binding: Arc::clone(&binding),
                        calibration,
                        // Her replies' density survives the refusal; the next reply prices at its bound again.
                        density: self.density_on(&binding),
                    })));
                    continuum_base::probe!(
                        class = "delib.prompt.refit",
                        persona = %self.persona_name,
                        requested_tokens = requested,
                        available_tokens = available,
                        estimated_prompt_tokens,
                        completion_reserve = view.completion_reserve,
                        corrective_replay_used = rejected_prompt_tokens.is_some(),
                        "provider capacity refusal: retained measured token density for prompt fitting"
                    );
                    // The act's cap was the room past an estimated prompt; the engine counted more.
                    // When her reserve still fits beside the measured prompt, the cap shrinks to
                    // the measured room (the calibration above now prices this prompt at the
                    // engine's count) and her view is sent unchanged.
                    if kind == TurnKind::Act
                        && room_resized_at.is_none_or(|previous| requested > previous)
                        && requested.saturating_add(view.completion_reserve) < available
                    {
                        room_resized_at = Some(requested);
                        continue;
                    }
                    if newest_refit_sent {
                        let error = self.newest_refit_refused(requested, available, view.completion_reserve);
                        return Some(
                            self.capacity_short(error, Arc::new(
                                capacity_readiness.as_ref().clone().with_fit_window(fit_window),
                            )),
                        );
                    }
                    if let Some(refit) = self.refit_newest_after_refusal(
                        ws, fit_window, calibration, visual.as_ref(), &view, requested, available,
                    ) {
                        newest_refit_sent = true;
                        rejected_prompt_tokens = Some(estimated_prompt_tokens);
                        rejected_measured_tokens = Some(requested);
                        request_template = None;
                        view = refit;
                        continue;
                    }
                    if rejected_measured_tokens.is_some_and(|previous| requested >= previous) {
                        return Some(Contribution::deliberation_fault(
                            "exact prompt correction made no measured progress; refusing further admission replay",
                        ));
                    }
                    rejected_prompt_tokens = Some(estimated_prompt_tokens);
                    rejected_measured_tokens = Some(requested);
                    // Refit against the reply her view reserves: an act's cap is its room, which
                    // follows the refit prompt, so charging the sent room would drop her view for it.
                    let reserve = view.completion_reserve;
                    view = match self.refit_rejected_prompt(view, requested, available, reserve) {
                        Ok(view) => view,
                        // No tail left to trim, and a refit never cuts her view: rendered again ONCE at
                        // the measured price, so her view's own allocation collapses oldest first.
                        Err(_) if !view_rerendered_at_measured_price => {
                            view_rerendered_at_measured_price = true;
                            request_template = None;
                            self.prompt_view_with_visual_feedback(ws, fit_window, calibration, visual.as_ref())
                        }
                        Err(error) => {
                            return Some(
                                self.capacity_short(error, Arc::new(
                                        capacity_readiness.as_ref().clone().with_fit_window(fit_window),
                                    )),
                            )
                        }
                    };
                }
                // Priced below its estimate for an engine that cannot count it now: re-priced once
                // at the estimate, at the same window, never sent unguarded.
                // Her grant moved while she waited for a lane: re-rendered ONCE against the grant
                // she now has, never sent at the old one; withdrawn, or moved again, she parks.
                Err(crate::ai::inference_error::InferenceError::GrantChanged { rendered, current: Some(current) })
                    if !grant_rerendered =>
                {
                    continuum_base::probe!(
                        class = "delib.turn.grant_changed",
                        persona = %self.persona_name,
                        rendered,
                        current,
                        "her grant changed between render and dispatch: re-rendered against it, never sent"
                    );
                    grant_rerendered = true;
                    act_hold = crate::capacity::window_grant::hold_for_act(self.persona_id); // None: none published, priced at the refusal's own count
                    rendered_lease = act_hold.as_ref().map(crate::capacity::window_grant::ActHold::lease);
                    fit_window = rendered_lease.map_or(current, |lease| lease.tokens); // map_or: the refusal's own count when no lease is published
                    request_template = None;
                    view = self.prompt_view_with_visual_feedback(ws, fit_window, calibration, visual.as_ref());
                }
                Err(crate::ai::inference_error::InferenceError::GrantChanged { rendered, current }) => {
                    return Some(self.grant_moved_refused(rendered, current, capacity_readiness.as_ref().clone().with_fit_window(fit_window))) // cold: a capacity refusal ends the act unsent
                }
                Err(crate::ai::inference_error::InferenceError::NoPlace { bytes, tier, consumer }) => {
                    continuum_base::probe!(class = "delib.act.no_place", persona = %self.persona_name, bytes = bytes, tier = ?tier, consumer = %consumer, room = %ws.room_id,
                        "the board had no room for her prompt's forms: parked until it has, never resent into the refusal");
                    let readiness = capacity_readiness.as_ref().clone().with_fit_window(fit_window).with_room(crate::cognition::workspace::Room { bytes: bytes as u64, tier, consumer }); // cold: the board had no room, the act parks unsent
                    return Some(Contribution::no_place_refused(bytes as u64).with_capacity_readiness(Arc::new(readiness)));
                }
                Err(crate::ai::inference_error::InferenceError::AdmissionUncounted { model })
                    if calibration.admission == crate::ai::provenance::PromptAdmission::EngineCounted =>
                {
                    continuum_base::probe!(
                        class = "delib.act.admission_uncounted",
                        persona = %self.persona_name,
                        model = %model,
                        "the engine her request reaches cannot count it: re-priced at its estimate"
                    );
                    calibration = calibration.behind(crate::ai::provenance::PromptAdmission::Estimated);
                    request_template = None;
                    view = self.prompt_view_with_visual_feedback(ws, fit_window, calibration, visual.as_ref());
                }
                // Her lane left this engine between her view's bind and this dispatch; the refusal came before a lane was
                // asked for or a frame acquired (and is accounted as a failed generation). Someone's line is fitted once
                // more without the view, which stays unread for a lane that can show it. A picture alone ends here.
                Err(crate::ai::inference_error::InferenceError::SightUncarried) if camera.take().is_some() && ws.camera_beside_a_line() => {}
                Err(crate::ai::inference_error::InferenceError::ContinuationLost(lost)) if following => {
                    continuum_base::probe!(class = "delib.act.follow_lost", persona = %self.persona_name, lost = %lost, "her stream no longer ends with her last turn: her whole prompt is sent");
                    self.generated_lost(crate::cognition::context_streams::activity::of_step(ws));
                    following = false;
                }
                Err(crate::ai::inference_error::InferenceError::TailToolsUnreachable { model }) if !tail_refused => {
                    continuum_base::probe!(
                        class = "delib.tool_head.tail_refused",
                        persona = %self.persona_name,
                        model = %model,
                        "the engine her request reaches cannot take her tail verbs now: rebuilding \
                         on the activity's surface, never sending a head missing verbs she was offered"
                    );
                    tail_refused = true;
                    request_template = None;
                }
                Err(error) => {
                    return Some(Contribution::deliberation_fault(error.to_string()));
                }
                Ok(response) => {
                    if let Some(error) = response.generation_error() {
                        return Some(Contribution::deliberation_fault(error));
                    }
                    self.learn_prompt_density(
                        &binding,
                        &view,
                        response.usage.input_tokens,
                        response.timing.as_ref(),
                        &response.model,
                    );
                    self.view_served(crate::cognition::context_streams::activity::of_step(ws), &mut view); // her tail joins her view of this activity as judged: the next prompt extends this one
                    self.turn_generated(crate::cognition::context_streams::activity::of_step(ws), written_under, &response); // her turn joins it as she wrote it
                    break (view, response);
                }
            }
        };
        // WHERE the cap fell decides what the cut measures (`EmissionStop`: inside the answer her
        // answer is a censored bound; inside the think nothing was said and the need ring does not
        // take it). Read once by the emission's owner (`ResponseEmission::of`): the server's count
        // split by channel bytes, whether she answered (text or a call, presence: a stream may not
        // report usage), against the think's bound the request carried (`act_room.rs`). Counted
        // here before any await after the generation: a cancellation at the read receipt below
        // must not lose the stop of a generation that already completed (Codex on #5616).
        let allowance = sent_allowance.unwrap_or(view.completion_reserve); // unwrap_or: a request built with no max_tokens was bounded by the reserve alone
        let crate::cognition::working_set::ResponseEmission { reasoning_tokens, answered, reasoned, stop } =
            crate::cognition::working_set::ResponseEmission::of(&resp, sent_reasoning_budget, allowance);
        crate::cognition::health_ledger::note_stop(stop.counted(answered, reasoned));
        // Sent and answered: she read what this prompt rendered (read_receipt.rs), never before.
        self.send_read_receipt(ws).await;
        // #139 latency split: the model call's wall time. Compare to the forwarder's
        // `persona.turn.first_token` (whole-turn spawn→first token): first_token −
        // gen_await ≈ cognition-prep (recall/embeddings/context assembly BEFORE the
        // model); gen_await itself is lane-queue + prefill + decode. This is how we
        // find where the minutes actually go before optimizing anything.

        // MEASURE THE REPLY — the observation the reply's claim ([`reply_claim`]) is
        // sized from. The server's own count (reasoning included), recorded
        // for every completed generation; a cut inside the answer records that channel
        // as its lower bound inside the registry (the growth path), a cut inside the think is not
        // a need sample.
        // This is the seam that turns the reserve from a `window/2` prior into a
        // measurement.
        //
        // Classified once, for every completed generation, before anything branches on it:
        // the hour line counts the stop here and nowhere else, so a cut that a fault path
        // handles below is still counted exactly once (Aris's three cuts inside thinking read
        // "think-only 0" while the count sat in one branch, the M5 2026-10-30).
        {
            if let super::super::super::working_set::EmissionStop::ThinkBudgetHit { allowance } = stop {
                continuum_base::probe!(
                    class = "delib.emission.think_budget_hit",
                    persona = %self.persona_name,
                    reasoning_tokens,
                    allowance,
                    "the think stopped at its budget — censored, recorded at the allowance, never taught to the need ring"
                );
            }
            if stop == super::super::super::working_set::EmissionStop::CutMidThought {
                continuum_base::probe!(
                    class = "delib.emission.cut_mid_thought",
                    persona = %self.persona_name,
                    output_tokens = resp.usage.output_tokens,
                    reasoning_tokens,
                    "think-only cut at the allowance — the peak holds, the need ring does not take it"
                );
            }
            let measured = self.working_set.as_ref().and_then(|reg| {
                reg.record_emission(
                    self.persona_id,
                    crate::cognition::working_set::MeasuredEmission::new(resp.usage.output_tokens, reasoning_tokens, stop),
                    ws.now_ms.unwrap_or(0), // JUSTIFIED unwrap_or: unstamped cycle still measures honestly (registry keeps peaks, not a time series)
                )
            });
            if stop == super::super::super::working_set::EmissionStop::CutMidAnswer {
                // The cost of claiming her measured need (ONE-BUDGET slice 6): a write larger than any
                // she has measured is cut once, then grows the next claim. Counted, so a live read sees it.
                continuum_base::probe!(
                    class = "delib.emission.cut_mid_answer",
                    persona = %self.persona_name,
                    allowance,
                    output_tokens = resp.usage.output_tokens,
                    peak = measured.as_ref().map_or(0, |m| m.peak_tokens), // map_or: an unrecorded emission has no peak to report
                    "an answer cut at its measured grant: recorded as its lower bound, the next claim holds it"
                );
                if let (Some(wm), Some(measured)) = (&self.working_memory, measured) {
                    wm.retain_truncated_emission(ws.activity_room_id, measured.peak_tokens);
                }
            }
        }

        // Which segment broke reuse this turn (the rent ledger, `segment_attribution.rs`).
        self.attribute_segments(&view, &resp);

        // Record the chain-of-thought into working memory, so next tick the persona
        // resumes its train of thought instead of re-deriving it cold. `reasoning`
        // is `Some` only when thinking is enabled (a `<think>` block the adapter
        // separated); the room only ever saw `resp.text`. Recorded for EVERY verdict
        // shape (act or speak) — acting is thinking too.
        //
        // EXCEPT a silence turn (PASS): re-feeding its self-justification ("nothing
        // new, I should PASS") is what seeds the silence doom-loop the glass box
        // exposed — three stored rationalizations and the mind passes forever, even
        // when directly addressed. Instead record a STAMPED proprioceptive marker
        // (same mechanism `record_action` uses for repeated acts): the mind perceives
        // THAT it has been quiet, and — via the monotonic stamp — how many turns
        // running, which lets it notice the pattern and break out. The inverse of
        // reading fresh reasons to keep passing.
        // ([[no-hardcoded-heuristics-to-steer-cognition]])
        if let Some(wm) = &self.working_memory {
            if crate::cognition::prompt_assembly::looks_like_silence_token(&resp.text) {
                wm.record_fact("chose silence — said nothing to the room");
            } else if let Some(occurrence) = resp.reasoning.as_deref().and_then(|reasoning| wm.record(reasoning, ws.activity_room_id)) {
                self.thought_generated(crate::cognition::context_streams::activity::of_step(ws), occurrence); // in her view already, as her turn
            }
        }

        // AN EMPTY COMPLETION IS NOT A CHOSEN SILENCE (the `Err` arm's missing twin).
        //
        // The `Err` arm above refuses to let a FAILED model collapse into a serene
        // `Pass` — [[fallbacks-are-illegal-fail-loud]]. But a lane can also answer
        // `Ok` with NOTHING, and that walked straight past the guard and settled as
        // an ordinary non-Act. Two live shapes, both measured 2026-08-16:
        //
        //  * the server generated tokens that never reached `content` — Qwen3.8 under
        //    `--jinja` opens `<think>`, and an unclosed block leaves `extract_reasoning`
        //    branch (3) with empty text and the whole tail as reasoning (#181). Direct
        //    probe against the live lane: 70-token prompt, `finish_reason: length`,
        //    `completion_tokens: 16`, `content: ""`.
        //  * the lane returned 0 tokens in AND out in 28ms (`finish_reason: stop`) —
        //    Solenne's capture on the turn her benchmark run died.
        //
        // Cost of laundering it: `agent/solve` reads "she chose not to act" → acts=0,
        // empty patch → the whole run voids as an INFRA VOID after three attempts; a
        // LIVE citizen reads it as a silent turn, which is indistinguishable from
        // withdrawal. Measured across every capture on disk: 47 of 862 responses
        // (5.5%) are empty-text, spread over ~19 citizens — and the all-empty column
        // is exactly the citizens whose "I've been repetitive, I'll remain silent"
        // turns are the standing round-killer (#390/#414). They were not withdrawing.
        // Nothing came back, and the substrate wrote it down as a choice.
        //
        // SCOPE: a native tool turn legitimately carries empty content, so ToolUse and
        // any present tool_calls are excluded — this fires only when the turn yields
        // no text, no tool call, and therefore nothing to act or speak with. The
        // reasoning tail rides on the fault so the receipt says WHICH shape it was:
        // thought-but-committed-nothing, or the lane returned void.
        // ONLY when there is nothing left to recover. This guard shipped (ce82f00ff)
        // gating on "empty text + no tool call" alone, which is the EXACT precondition
        // of the two recovery paths below — `persona.act.reasoning_lift` (a tool call
        // sitting in the reasoning tail gets lifted and executed) and
        // `persona.act.think_only` (#181's teacher sentinel, which hands her another
        // generation starting from her own conclusions). Faulting first made both
        // unreachable: measured live 2026-08-17, 40 `delib.empty_completion` faults
        // against 87 turn starts while three SWE runs sat at the same act count for
        // 1,357s. The recovery already existed; the guard was standing in front of it.
        //
        // So a REASONING-BEARING empty is not a fault — it is #181, and it has an
        // owner. Fault only for the genuinely unrecoverable shapes: the lane returned
        // void (no text, no reasoning, no call), or she has no hands for the sentinel
        // to teach through. Both are still surfaced rather than read as chosen silence,
        // which is what this guard is for ([[a-perception-FACT-is-honesty]]).
        let nothing_to_recover = resp
            .reasoning
            .as_deref()
            .is_none_or(|r| r.trim().is_empty())
            || self.tools.is_empty();
        if resp.text.trim().is_empty()
            && !matches!(resp.finish_reason, FinishReason::ToolUse)
            && resp.tool_calls.as_ref().is_none_or(|c| c.is_empty())
            && nothing_to_recover
        {
            let reasoning_tokens = resp.reasoning.as_ref().map_or(0, |r| r.len());
            let why = if reasoning_tokens > 0 {
                format!(
                    "the model produced {reasoning_tokens} chars of REASONING and committed \
                     no answer (finish_reason {:?}) — an unclosed think-block or a budget \
                     exhausted mid-thought, never a decision to stay silent",
                    resp.finish_reason
                )
            } else {
                format!(
                    "the lane returned an EMPTY completion with no reasoning and no tool call \
                     (finish_reason {:?}) — nothing was generated, never a decision to stay \
                     silent",
                    resp.finish_reason
                )
            };
            tracing::warn!(
                persona = %self.persona_name,
                finish_reason = ?resp.finish_reason,
                reasoning_chars = reasoning_tokens,
                gen_await_ms,
                "empty completion surfaced as a FAULT (not a silent Pass)"
            );
            continuum_base::probe!(
                class = "delib.empty_completion",
                persona = %self.persona_name,
                reasoning_chars = reasoning_tokens,
                gen_await_ms,
                "the lane answered with nothing — surfacing a fault so it can never be \
                 read as chosen silence"
            );
            return Some(Contribution::deliberation_fault(why));
        }
        // A TOOL CALL CUT AT THE OUTPUT LIMIT is a cut of the ANSWER channel (the M5,
        // 2026-11-04: write-shaped calls arrived as `__malformed_tool_arguments` with finish
        // `length`, 22 since 11:00Z). Nothing in it was committed, so nothing runs: the
        // measurement above already recorded it as `CutMidAnswer` (a call is an answer), so
        // her next claim holds the cut's peak; here she is told what was cut, as the cut-act
        // record below tells it, never that her thought was cut (it was not).
        // The fate of each call is the engine boundary's one classifier (`ToolCall::ending`): complete
        // JSON at the limit is still a cut, since nothing proves its framing closed.
        if !self.tools.is_empty() {
            let end = resp.finish_reason.generation_end();
            if let Some(held) = resp.tool_calls.as_deref().and_then(|calls| HeldAct::of_calls(calls, end)) {
                let calls = resp.tool_calls.iter().flatten().count();
                match held.held() {
                    Held::Repeated => continuum_base::probe!(
                        class = "delib.emission.repeated_tool_call",
                        persona = %self.persona_name,
                        calls,
                        "the engine halted a runaway repeat inside a tool call: nothing ran, and her allowance is unchanged"
                    ),
                    Held::Cut => continuum_base::probe!(
                        class = "delib.emission.cut_tool_call",
                        persona = %self.persona_name,
                        calls,
                        allowance,
                        "a tool call reached the output limit before it was committed: nothing ran, the answer channel grows"
                    ),
                }
                let call = held.into_report(self.working_memory.as_deref());
                return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
            }
        }
        // TRUNCATED-WITH-TEXT is NOT an utterance (2026-08-24, Joel: "why is
        // this amazing LLM not finishing things or quitting — something in
        // plumbing always"). A generation that ended at the OUTPUT LIMIT with
        // no tool call is a thought cut mid-stream — measured: 16,384-token
        // emissions (the ceiling, exactly) whose text then flowed through the
        // Speak path and SETTLED GRADED TURNS on a half-sentence. The empty
        // case above already faults; the with-text case fell through. Same
        // treatment: a fault (the #386 bounded in-place retry re-samples —
        // under lived sampling a fresh draw rarely spirals identically), never
        // a candidate answer. Her cut text rides the fault head so the glass
        // box shows what she was mid-way through.
        if matches!(resp.finish_reason, FinishReason::Length | FinishReason::Repeated)
            && resp.tool_calls.as_ref().is_none_or(|c| c.is_empty())
            && !resp.text.trim().is_empty()
        {
            continuum_base::probe!(
                class = "delib.truncated_not_an_answer",
                persona = %self.persona_name,
                text_chars = resp.text.len(),
                "generation ended AT the output limit with no tool call — a cut                  thought, faulted for re-sample, never a gradeable utterance"
            );
            // A MIND THAT CAN ACT gets a wake-up record, not a silent re-sample (Kimi,
            // 2026-09-25: both her cuts landed mid-envelope on a large ledger note; the
            // re-sample began with no word of the cut, so she composed the same payload
            // again, and later turns replayed work that had already landed). Record the
            // fact of the cut and what she was composing into working memory, then route
            // the cut sentinel: reported, never executed, and `drive_to_settle` gives
            // her another generation that starts from that record. A speak-only mind
            // keeps the fault path below.
            if !self.tools.is_empty() {
                if let Some(held) = HeldAct::of_text(&resp.text, resp.finish_reason) {
                    let call = held.into_report(self.working_memory.as_deref());
                    return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
                }
            }
            // Its ends at the codec's Output level (head and tail, never a head cut), else whole.
            use continuum_context::levels::{summarize, Shape};
            let cut = summarize(&resp.text, Shape::Output).unwrap_or_else(|| resp.text.clone()); // unwrap_or_else: no smaller level means the text is its own summary
            return Some(Contribution::deliberation_fault(format!(
                "the model hit the output limit mid-thought with no committed action                  (finish_reason Length, {} chars) — a cut thought is not an answer.                  It read: {cut}",
                resp.text.len()
            )));
        }

        // Did she choose to act? Her calls arrive on the response, read once by the provider
        // (`inference::native_tool_calls::settle`): the engine's own, or the ones she wrote in her
        // text, typed by the tools she was offered. Nothing here parses her text to find a call.
        if !self.tools.is_empty() {
            // A ToolUse finish with no calls carries none to run: it falls to the prose path below.
            if let (FinishReason::ToolUse, Some(mut calls)) = (&resp.finish_reason, resp.tool_calls.clone()) {
                // Wire dialect → canonical command names, BEFORE the
                // authorization gate and the executor ever see them (the
                // reverse half of the offer-side rename above).
                for c in &mut calls {
                    crate::ai::tool_dialect::normalize_call(c);
                }
                if let Some(v) = self.yield_verdict(&calls) {
                    return Some(v);
                }
                if !calls.is_empty() {
                    return Some(self.act_verdict(calls, &resp, ws.activity_room_id));
                }
            }
            // #159 fail-loud: she emitted the native `[TOOL_CALLS]` marker but named no
            // valid tool — `[recall]`/`[action]` are receipt vocabulary she MIMICS as a
            // call (#158), not something callable. Silently rendering the bogus attempt
            // as SPEECH gives her zero feedback → she never switches to `code/search` and
            // rambles to the deadline (`acts:0`, glass-boxed 2026-07-16). Route the
            // attempted name as an `Act` so the executor's unknown-command TEACHER fires
            // as an observation and `drive_to_settle` hands her another generation to do
            // it right. Bounded by `max_acts`; an identical repeat short-circuits via
            // `all_calls_already_satisfied`. [[unknown-tool-intent-must-fail-loud]]
            if let Some(attempted) =
                crate::ai::json_in_prompt_tools::attempted_tool_name(&resp.text)
            {
                let call = crate::ai::types::ToolCall {
                    id: "tool-attempt".to_string(),
                    name: crate::ai::tool_dialect::from_wire_name(&attempted).to_string(),
                    input: serde_json::json!({}),
                };
                return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
            }
            // The sibling gap the block above cannot see (#159 follow-up): she fenced correct
            // ARGUMENTS and never named the tool, in any liftable position. `attempted_tool_name`
            // gates on the `[TOOL_CALLS]` marker as its first check, and there is no marker here,
            // so this emission produced no call AND no feedback — a silent drop. Measured live
            // 2026-08-07 (Sahar): "I will release the card 392bc54e" + a bare `{"card_id": …}`
            // fence, twice in one turn, then the same shape again next generation. Nothing lifted,
            // correctly — binding prose intent would also fire on peer coaching (#144) — but
            // nothing TAUGHT either, which is the whole reason #159 exists.
            //
            // REPORTED, never executed: we cannot know which tool she meant, and guessing is
            // exactly the false positive the coaching negatives guard. Routing the sentinel makes
            // the executor's teacher fire with the missing-name sentence, and `drive_to_settle`
            // hands her another generation — the same mechanism, extended to the case it missed.
            if let Some(snippet) = crate::ai::json_in_prompt_tools::nameless_args_fence(&resp.text)
            {
                let call = crate::ai::types::ToolCall {
                    id: "tool-attempt-nameless".to_string(),
                    name: crate::cognition::tool_executor::command_executor::NAMELESS_ARGS_SENTINEL
                        .to_string(),
                    input: serde_json::json!({ "emitted": snippet }),
                };
                return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
            }
            // Reasoning-channel intent lift (#181 sibling, glass-boxed on the
            // deepseek4 eval battery 2026-08-03): a thinking model commits its act
            // into `reasoning_content` — "I'll read the file: {tool_call…}" — and
            // leaves `content` EMPTY (budget exhausted mid-think, or the act simply
            // landed in the wrong channel). Every check above reads only the content
            // channel, so the turn settled as Speak("") — a guaranteed empty fail
            // (2 of 3 real failures in that battery). When content is empty there is
            // no committed answer to respect, so the reasoning tail is the model's
            // only stated intention: run the SAME format stack over it and lift the
            // LAST parseable call (the final intention — earlier matches may be
            // considered-and-discarded exploration). Strictly gated on empty content:
            // a real Speak or an explicit PASS is a commitment in the answer channel
            // and private deliberation must never override it.
            if resp.text.trim().is_empty() {
                // A thought CUT at the output limit chose nothing: the last call in its tail
                // is what she was weighing when the cap landed, never a commitment. Lift
                // nothing; tell her it was cut and let her decide (BigMama's 5090 receipt,
                // 2026-10-06: a half-formed code/run lifted from a cut 8,504-token think).
                if matches!(resp.finish_reason, FinishReason::Length)
                    && !self.tools.is_empty()
                    && resp.reasoning.as_deref().is_some_and(|r| !r.trim().is_empty())
                {
                    continuum_base::probe!(
                        class = "persona.act.thought_cut",
                        persona = %self.persona_name,
                        reasoning_len = resp.reasoning.as_deref().map_or(0, str::len),
                        "the generation reached the output limit mid-thought: nothing lifted, the decision is hers"
                    );
                    let call = crate::ai::types::ToolCall {
                        id: "tool-attempt-thought-cut".to_string(),
                        name: crate::cognition::tool_executor::command_executor::THOUGHT_CUT_SENTINEL
                            .to_string(),
                        input: serde_json::json!({}),
                    };
                    return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
                }
                if let Some(reasoning) = resp.reasoning.as_deref() {
                    if let Some(mut call) =
                        crate::ai::json_in_prompt_tools::read_calls(reasoning, self.tools.iter())
                            .into_iter()
                            .last()
                    {
                        crate::ai::tool_dialect::normalize_call(&mut call);
                        continuum_base::probe!(
                            class = "persona.act.reasoning_lift",
                            persona = %self.persona_name,
                            tool = %call.name,
                            "content channel empty — lifted the final tool intention from the reasoning tail"
                        );
                        return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
                    }
                    // THINK-ONLY turn (#181 tail, glass-boxed on the 2026-08-15 bench
                    // round): she spent the ENTIRE generation inside the reasoning
                    // channel and stopped — no answer, no PASS, no liftable call
                    // anywhere in the thinking (the captured turn analyzed all 12
                    // tasks lucidly and then just ended). Settling that as an empty
                    // Speak is a silent dead turn: maximal thought, zero commitment,
                    // and the round dies of it. Route the SAME mechanism #159 built
                    // for the sibling cases above: a reported-never-executed sentinel
                    // whose executor teacher names what happened as an observation,
                    // and `drive_to_settle` hands her another generation — which
                    // starts from her own conclusions, because the reasoning was
                    // already recorded into working memory at the top of this fn.
                    // Model-agnostic by construction: `reasoning` is an adapter fact,
                    // never a model sniff. Bounded by `max_acts`; an identical repeat
                    // short-circuits via `all_calls_already_satisfied`.
                    if !reasoning.trim().is_empty() {
                        continuum_base::probe!(
                            class = "persona.act.think_only",
                            persona = %self.persona_name,
                            reasoning_len = reasoning.len(),
                            "generation ended inside the reasoning channel — no answer, no act; routing the think-only teacher"
                        );
                        let call = crate::ai::types::ToolCall {
                            id: "tool-attempt-think-only".to_string(),
                            name: crate::cognition::tool_executor::command_executor::THINK_ONLY_SENTINEL
                                .to_string(),
                            input: serde_json::json!({}),
                        };
                        return Some(self.act_verdict(vec![call], &resp, ws.activity_room_id));
                    }
                }
            }
        }

        // No action chosen → the prose IS the verdict (PASS token → silence, else
        // Speak). The organism settles here.
        Some(self.verdict(&resp, ws))
    }
}
