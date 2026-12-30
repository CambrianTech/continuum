use super::*;

/// The kind of turn a completion is for — its latency budget and its runaway bound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnKind {
    /// A work turn: deliverable + hands — a tool call plus a short plan.
    Act,
    /// Every other turn — a reply in a room, or a workspace turn with nothing
    /// deliverable: a sentence and a reason. A short turn, on a thinking model, is
    /// still a THINK and then a sentence.
    Pass,
}

impl TurnKind {
    /// The seconds the TIME term of the allowance is derived from — a floor on a fast
    /// lane, never the bound (see [`output_allowance`]).
    fn latency_budget_secs(self) -> f64 {
        match self {
            Self::Act => LlmDeliberationFaculty::ACT_LATENCY_BUDGET_SECS,
            Self::Pass => LlmDeliberationFaculty::PASS_LATENCY_BUDGET_SECS,
        }
    }

    /// The tokens this turn kind decodes within its latency budget at the measured `tps`: the
    /// time term the allowance reports and the ceiling a reply may test upward to. `None` with no
    /// measured rate (after a restart the rate reads 0), so nothing grows on a guess.
    pub(super) fn time_term(self, tps: Option<f64>) -> Option<u32> {
        tps.filter(|t| t.is_finite() && *t > 0.0)
            .map(|t| (self.latency_budget_secs() * t).round() as u32)
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Act => "act",
            Self::Pass => "pass",
        }
    }
}

/// The reported terms beside a turn's allowance — every field rides the
/// `delib.turn.output_allowance` receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OutputAllowance {
    /// `latency budget × her decode rate`; `None` when no rate is known on this box.
    pub(super) time_term: Option<u32>,
    /// Her measured reasoning + answer need; `None` until measured.
    pub(super) need_term: Option<u32>,
    /// What the request carries as `max_tokens` — the reply's flex grant.
    pub(super) allowance: u32,
    /// The measured need did not fit the grant the window left — said, not hidden.
    pub(super) need_clipped: bool,
}

/// What the turn is EXPECTED to use beside the allowance it was granted: `time budget ×
/// her decode rate` and her measured reasoning + answer need. Reported, never the
/// bound: the bound is the reply's flex grant ([`reply_claim`]).
///
/// Why both terms are still read (the M5, 2026-09-20 20:58–21:14Z): #4194 sized the
/// allowance as TIME alone. After a restart her rate read 0.0 and the allowance fell to
/// a floor — `kind=pass measured_tps=0.0 allowance=768`, `kind=act allowance=1500` —
/// and two turns ended inside the reasoning channel (`persona.act.think_only
/// reasoning_len=2730`, `2112`): no answer, no act. So the NEED term sizes the reply's
/// claim ([`reply_claim`]) and the time term is reported beside it. A 0.0 or NaN rate
/// is no rate.
///
/// THE MEASUREMENTS ARE EXPECTATIONS, NEVER THE CEILING (the 5090, 2026-10-06): a p90
/// need with headroom is exceeded by about one turn in ten, and a cut tool call commits
/// nothing (Kimi's `tools/<cut at the output limit> ✗`, allowance 10,177 = need). So the
/// allowance is the grant plus every token no other claim took, under the runaway bound.
pub(super) fn output_allowance(
    kind: TurnKind,
    tps: Option<f64>,
    need: Option<super::super::working_set::OutputNeed>,
    allowance: u32,
) -> OutputAllowance {
    let time_term = kind.time_term(tps);
    let need_term = need.map(|n| n.total());
    let allowance = allowance.max(1);
    OutputAllowance {
        time_term,
        need_term,
        allowance,
        need_clipped: need_term.is_some_and(|n| n > allowance),
    }
}

/// Whose page a faculty's turns warm: the mind's ONE page, or a measurement fork's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageOwner {
    Mind,
    Fork,
}

impl LlmDeliberationFaculty {
    /// This faculty thinks for a measurement FORK of the mind (an eval exam beside her):
    /// its turns warm their own page per room and never queue behind her act
    /// (`slots::PageKey::Fork`). Set only by `fork_eval_cycle`.
    pub fn forked(mut self) -> Self {
        self.page_owner = PageOwner::Fork;
        self
    }

    /// Her hippocampus's frames: what it surfaced, read as her view's recall Collection.
    pub(crate) fn with_recalled(mut self, recalled: continuum_flow::dataflow::Reader<crate::cognition::context_streams::recall::RecalledFrame>) -> Self {
        self.recalled = Some(recalled);
        self
    }

    /// The page this faculty's turns in `room` warm: the mind's ONE page, or a fork's own.
    /// Must agree with the engine's `SlotClass::page_key` over [`Self::turn_purpose`].
    pub(super) fn page(&self, room: Uuid) -> Option<crate::inference::slots::PageKey> {
        use crate::inference::slots::PageKey;
        if self.page_owner == PageOwner::Fork {
            PageKey::fork(self.persona_id, room)
        } else {
            PageKey::mind(self.persona_id)
        }
    }

    /// The purpose a turn of `kind` announces: its reasoning budget, and (mind or fork)
    /// which page the engine warms for it.
    pub(super) fn turn_purpose(&self, kind: TurnKind) -> &'static str {
        use crate::inference::request_body::{
            ACT_PURPOSE, DELIBERATION_PURPOSE, FORK_ACT_PURPOSE, FORK_DELIBERATION_PURPOSE,
        };
        match (kind, self.page_owner) {
            (TurnKind::Act, PageOwner::Mind) => ACT_PURPOSE,
            (TurnKind::Pass, PageOwner::Mind) => DELIBERATION_PURPOSE,
            (TurnKind::Act, PageOwner::Fork) => FORK_ACT_PURPOSE,
            (TurnKind::Pass, PageOwner::Fork) => FORK_DELIBERATION_PURPOSE,
        }
    }

    /// Build a generation request for the message thread. Centralized so the
    /// first prompt and any future re-prompt share one shape. Takes the model
    /// binding as an already-loaded snapshot (`contribute` loads it ONCE per turn)
    /// so the requested `model` and the `max_tokens` reserve derived from
    /// `context_window` come from the SAME atomic {adapter, model, window} triple —
    /// a re-home landing mid-turn can never tear the model away from its window.
    /// One adapter attempt through the existing hold, lane, prefill and capture
    /// boundaries. A capacity refusal returns its typed receipt to the fitter;
    /// no model output has been accepted or tools executed by a rejected attempt.
    pub(super) async fn generate_for_workspace(
        &self,
        ws: &Workspace,
        binding: &ModelBinding,
        context_window: u32,
        request: TextGenerationRequest,
        // What the adapter enforces at dispatch (`DispatchTerms`): her think budget and admission.
        terms: crate::ai::types::DispatchTerms,
        planned: Planned<'_>,
        receipts: &mut Vec<crate::ai::provenance::GenerationReceipt>,
    ) -> Option<Result<TextGenerationResponse, crate::ai::inference_error::InferenceError>> {
        // Identity belongs to the submitted adapter request. Provider response IDs
        // remain separate, and one workspace can issue several calls.
        let request_id = request.request_id;
        // How much of this prompt her previous request already held (card 5b09111e).
        crate::cognition::prompt_prefix::observe(self.persona_id, &request);
        // Stage the request for the reuse split (card 9e4d61e8); settled below on its result.
        crate::cognition::prompt_prefix::stage_reuse(self.persona_id, request_id, &request);
        // The genome this turn runs on, read before the request moves: the receipt names it,
        // so the room's outcome for the turn can be credited to the genes that produced it.
        let genes = crate::ai::provenance::genes_of(request.active_adapters.as_deref());
        // Whether this prompt carries what only she may keep, said to the engine on every turn, captured or not: who
        // keeps her turns reads it there (`inference::kept_turns`).
        // Read where her view was rendered into this prompt and carried with it here: her view is not read again.
        let hers = planned.hers.as_sent(planned.fitted, request.messages.len());
        let privacy = hers.privacy();
        let terms = crate::ai::types::DispatchTerms { privacy, ..terms };
        let mut capture = self.prompt_capture.as_ref().map(|sink| {
            // What a capture may keep: her private blocks projected away (CONTINUUM-ENGINE 5.1), and with any of them
            // here, none of the prompt's tokens.
            let kept = hers.projected(&request);
            let keep = match privacy {
                crate::inference::kept_turns::Privacy::Open => crate::inference::lived::Keep::Whole,
                crate::inference::kept_turns::Privacy::Private => crate::inference::lived::Keep::WithoutPrompt,
            };
            super::super::prompt_capture::CaptureLease::start(
                Arc::clone(sink),
                &super::super::prompt_capture::PromptCall {
                    request_id,
                    persona_id: self.persona_id,
                    room_id: ws.room_id,
                    context_window: Some(context_window),
                    cycle_id: (ws.cycle != super::super::workspace::CycleId::UNSTAMPED)
                        .then_some(ws.cycle.0),
                    cause: ws.cause.as_str(),
                    cause_root: ws.cause.root(),
                    replay_of: None,
                    thread: None,
                    terms: super::super::prompt_capture::CapturedTerms::of(&terms),
                    keep,
                },
                &kept,
            )
        });
        // #169 STREAMING: when THIS turn carries a token sink (a live Speak the caller
        // wants progressive), generate through `generate_stream` so each decoded chunk
        // is forwarded to the caller (→ persona.turn.delta → room/TTS/avatar). The
        // adapter returns the SAME full `TextGenerationResponse` either way
        // (`generate_text` IS `generate_stream` + accumulate), so everything below —
        // capture, working-memory, decision parse, act/speak — is byte-identical; only
        // DELIVERY timing changes. `None` (every non-streaming caller, every test) takes
        // the unchanged accumulate path. The sink carries BOTH Reasoning and Token
        // chunks; the consumer forwards only Token to output (think-deep/speak-answer).
        // #139 latency split: time the generate call (lane-queue + prefill + decode).
        // Compared against the forwarder's `first_token_ms` (spawn→first token, the
        // WHOLE turn), this localizes the minutes-to-first-token: if `gen_await_ms`
        // is large, it's the model/lane (queue+prefill); if small, the time is in
        // cognition-prep BEFORE generation (recall/embeddings/context assembly).
        // #139 serving-lane admission, priced by priority. Acquire a decode lane for the
        // model-call window ONLY (queue+prefill+decode); the RAII permit also carries the
        // in-flight gauge marker (so the self-tick saturation read stays accurate) and, for
        // NON-directed calls, a slot in the (MAX_LANES-1) non-directed budget — reserving
        // at least one lane for a directed (addressed) turn so it never queues behind idle
        // musing or a long ambient turn. Directed calls take from the full pool. Scoped to a
        // block so every lane releases the instant generation returns — downstream
        // capture/parse/act hold nothing. [[conversational-latency-is-a-misdirection-budget]]
        // Resolve a switch ONCE: admission and dispatch must use the same concrete
        // handle even if placement changes while this call waits. A later call that
        // falls home resolves again and acquires the local permits normally.
        let adapter = match binding.adapter.generation_target() {
            Some(target) => target,
            None => Arc::clone(&binding.adapter),
        };
        // Her camera views go through the door of THIS resolved lane, or nowhere: one that cannot show them refuses
        // the turn here, before a lane is asked for, her
        // pulse is touched or a frame is acquired. The refusal is accounted below like any failed generation.
        let lane = Lane::resolved(Arc::clone(&adapter), planned.frames, binding.requested_model(), seeing::door);
        if ws.attention.requires_priority() {
            // #2561: foreground engagement marks the organism ACTIVE (with linger).
            // Human opportunity remains active without asserting a literal address.
            crate::cognition::activity_gate::note_directed();
        }
        let gen_result = match lane {
            Err(refused) => Err(refused),
            Ok(lane) => {
            let _admission = self
                .admit_generation(super::admission::Asked { ws, request: &request, expected: planned.expected }, adapter.generation_admission(), &mut capture)
                .await?;
            // COGNITION PULSE per generation, not only per turn start. The claim-renewal
            // gate reads this stamp, and a single service-loop turn can run many acts: on
            // the M5 an act takes 7-9 minutes, so a multi-act turn outlives the 30-minute
            // lease while she is working inside it. Measured 2026-09-26: Aris's turn
            // started 01:07:52, she was acting through lane waits at 01:18 and 01:28, and
            // renewal was denied at 02:01:53 — her live claim on django-15098 read as
            // expired to the fleet (Kimi flagged it as a collision risk). Same class as
            // the detached-solve tick in `agent/solve` (#425): a lane granted for a
            // generation is her thinking this instant, the strongest witness there is.
            crate::cognition::extensions::touch_cognition_pulse(
                self.persona_id,
                continuum_base::time::EpochMs::now().millis(), // pre-1970 reads 0: a pre-1970 clock stamps 0, which DENIES renewal — the conservative direction, same as no stamp
            );
            crate::cognition::vitals_pulse::record_reasoning(self.persona_id);
            // THE DROP WITNESS (card ebce2ba0). From here the model IS producing, and
            // the only thing that still runs if this future is torn down is a `Drop`.
            // `InFlight` is that Drop: it counts the loss on the hour's ledger and says
            // what was in flight — the bound this turn stated for itself, how long it had
            // been running, and (on the non-observing path, which owns the stream) how
            // much answer, reasoning and how many COMPLETE tool calls were thrown away.
            // Five generations died here unwitnessed on the M5 2026-09-20 at 1,207,290 /
            // 1,228,814 / 1,491,253 / 1,492,283 / 1,492,456 ms — the act deadline, deleted
            // 2026-12-13: only a condemned engine ends a step now (`settle::until_step_ends`).
            if let Some(sink) = ws.token_sink.as_ref() {
                // The CALLER owns this stream (a live Speak), so the witness cannot see
                // the chunks and reports `observed = false` rather than a false zero.
                let mut witness = crate::cognition::generation_drop::InFlight::arm(
                    &self.persona_name,
                    request_id,
                    planned.expected,
                    None,
                );
                let result = _admission
                    .run(self.urgency_of(ws), lane.generate(request, terms, tokio::sync::mpsc::UnboundedSender::clone(sink)))
                    .await;
                witness.disarm();
                result
            } else {
                let (sink, receiver) = tokio::sync::mpsc::unbounded_channel();
                // The receiver is no longer thrown away: the witness holds it, so a drop
                // can drain what the model had already produced. Nothing reads it on the
                // healthy path — the accumulate still comes from the returned response.
                let mut witness = crate::cognition::generation_drop::InFlight::arm(
                    &self.persona_name,
                    request_id,
                    planned.expected,
                    Some(receiver),
                );
                let result = _admission
                    .run(self.urgency_of(ws), lane.generate(request, terms, sink))
                    .await;
                witness.disarm();
                result
            }
            }
        };
        // The actual submitted identity survives a provider-owned response ID.
        // Record every completed attempt, including a corrective capacity refusal,
        // independently of whether optional disk capture is installed.
        // The completed entry's cursor, not the submission's: only the completed entry
        // reads back as the request AND her response (card ad107e18).
        let completed = capture.as_mut().and_then(|lease| match &gen_result {
            Ok(response) => lease.finish(Some(response), None),
            Err(error) => lease.finish(None, Some(&error.to_string())), // cold: a failed generation
        });
        crate::cognition::prompt_prefix::settle_reuse(
            self.persona_id,
            request_id,
            gen_result
                .as_ref()
                .ok()
                .and_then(|r| r.timing.as_ref())
                .map(|t| (t.cached_tokens, t.prefill_tokens)),
        );
        let receipt = match &gen_result {
            Ok(response) => {
                crate::ai::provenance::GenerationReceipt::from_response(request_id, response)
            }
            Err(error) => {
                crate::ai::provenance::GenerationReceipt::faulted(request_id, error.to_string())
            }
        };
        // Counted where the served receipt is made, the one producer of the facts her service
        // window reads: in the window it was served in, whether or not her turn settles soon.
        if matches!(
            receipt.outcome,
            crate::ai::provenance::GenerationOutcome::Served { .. }
        ) {
            crate::cognition::resident_service::note_generation(self.persona_id);
        }
        receipts.push(
            receipt
                .with_capture(completed.as_deref())
                .with_genes(genes)
                .with_allocation(planned.allocation),
        );
        Some(gen_result)
    }

    pub fn build_request_within(
        &self,
        binding: &ModelBinding,
        // The request's cap for the view it is sent with ([`request_allowance`]): a pass's
        // grant (`DeliberationPromptView::completion_reserve`), an act's window room after
        // its prompt. Carried as `max_tokens` verbatim, never re-derived here.
        allowance: u32,
        messages: Vec<ChatMessage>,
        // Her surface as built: shared, never copied into the request (card 9cf06ade).
        tools: Option<std::sync::Arc<[NativeToolSpec]>>,
        system_prompt: String,
        stop_sequences: Option<Vec<String>>,
        // The room this turn speaks in — the ACTIVITY identity. It is authoritative
        // for the serving slot lease: warm KV is per (persona, room), so a persona
        // running N concurrent activities (N detached solves) each keeps its own warm
        // slot instead of all N collapsing onto one and thrashing (the 2026-08-26
        // KV-reuse-0% bug). None only for the roomless test rig.
        room_id: Option<uuid::Uuid>,
        // The kind of turn — its purpose on the wire and the terms its receipt reports
        // ([`output_allowance`]); its bound was already decided by [`reply_claim`].
        kind: TurnKind,
    ) -> TextGenerationRequest {
        let rate = crate::inference::decode_knee::rate_for(binding.requested_model());
        let need = self
            .working_set
            .as_ref()
            .and_then(|reg| reg.need_of(self.persona_id));
        let derived = output_allowance(kind, rate.tps, need, allowance);
        let max_tokens = derived.allowance;
        continuum_base::probe!(
            class = "delib.turn.output_allowance",
            persona = %self.persona_name,
            kind = kind.label(),
            rate_source = rate.source.label(),
            measured_tps = rate.tps.unwrap_or(0.0), // unwrap_or: 0.0 on the receipt means NO rate — rate_source says "none"; the derivation never used it
            time_term = derived.time_term.map_or(0, u64::from),
            need_measured = need.is_some(),
            reasoning_need = need.map_or(0, |n| u64::from(n.reasoning)),
            answer_need = need.map_or(0, |n| u64::from(n.answer)),
            need_term = derived.need_term.map_or(0, u64::from),
            need_clipped = derived.need_clipped,
            allowance = max_tokens,
            "the turn's output allowance — the reply's flex grant plus what no other claim took, under its runaway bound; time × her rate and her measured think + answer are what she is expected to use"
        );
        TextGenerationRequest {
            messages,
            system_prompt: Some(system_prompt),
            model: binding.model.clone(),
            provider: None,
            // Greedy override (the eval window) wins over her lived warmth so the
            // reward metric is reproducible; `None` (live cognition) → her own
            // configured temperature. Wait-free read, like `genome` below.
            temperature: Some((**self.decoding.load()).unwrap_or(self.temperature)), // unwrap_or: no greedy override is live cognition, at her own temperature
            // Generation is bounded inside the window the prompt was fitted to
            // ([`request_allowance`]): a pass by its grant in the one allocation, an act by
            // the room its prompt leaves (its answer is payload; its think is bounded by
            // the reasoning budget). Never past the window: left unbounded (`None`), a
            // verbose turn reaches `n_ctx`, and llama-server (started with `--embeddings`,
            // so context-shift is off) returns 500 "Compute error", muting the persona
            // for the whole tick. Never a const we picked ([[fallbacks-are-illegal-fail-loud]]).
            max_tokens: Some(max_tokens),
            top_p: None,
            top_k: None,
            // `None` here does NOT mean "no repetition penalty" — it defers to the
            // adapter, which for llama.cpp-family gateways (selected by the TYPED
            // `llamacpp_sampling_extensions` capability, never a provider-name match)
            // forwards `repeat_penalty` to the server, defaulting to 1.1 when we pass
            // None. That 1.1 is load-bearing: at llama.cpp's 1.0 default (disabled) a
            // small model can collapse into degenerate repetition — reprinting one line
            // to the token budget for a multi-minute, truncated turn (seen in the glass
            // box). Cloud OpenAI-compat providers don't accept the non-standard field,
            // so they correctly leave it off. TODO(#76): lift the penalty (like
            // temperature) onto the Model row so it's a per-model default the faculty
            // passes through, not an adapter magic number.
            repeat_penalty: None,
            frequency_penalty: None,
            repeat_last_n: None,
            // #150: peer-name turn-boundary stops when the caller derived them
            // from the burst (`peer_stop_sequences`) — generation ends where
            // her turn ends, never continuing the transcript as a teammate.
            stop_sequences,
            tools,
            tail_tools: None,
            view_messages: None,
            settled_messages: None,
            shown: None,
            fresh: None,
            tool_choice: None,
            response_format: None,
            // The genes her blocks run under (wait-free read; `genome_slot`): what she holds
            // until her view starts, then what the composer proposed. Empty → None, so the base
            // model runs with no LoRA; a gene rides into the request as `active_adapters`, which
            // the adapter injects as `"lora":[{id,scale}]`.
            active_adapters: {
                let genome = self.genome.applied();
                (!genome.is_empty()).then(|| genome.as_ref().clone())
            },
            user_id: None,
            room_id: room_id.map(|r| r.to_string()),
            // An ACT turn (the hands surface is offered) announces itself: the body
            // builder bounds the model's thinking on it (card 12ef9c10), the lane
            // class stays Turn. A PASS keeps the model's own thinking policy — there
            // is no per-request thinking switch on this type; its allowance holds the
            // measured think instead ([`output_allowance`]).
            purpose: Some(self.turn_purpose(kind).to_string()),
            persona_id: Some(self.persona_id.to_string()),
            // The turn's bound on the wire: her measured expectation with headroom
            // (card ba82d0a0). Every waiting seam takes max(its floor, this).
            turn_bound: None, // each attempt carries its own prompt's (`verdict/contribute.rs`)
            ..TextGenerationRequest::mint(Vec::new())
        }
    }
}

/// What a prompt's plan says of the call that sends it.
pub(super) struct Planned<'p> {
    /// What in the fitted prompt is hers alone, as read when her view was rendered into it.
    pub(super) hers: &'p super::prompt::Hers,
    /// How many messages the prompt had as fitted: the request leaves with these, or without its leading ones when
    /// it follows a generation of hers.
    pub(super) fitted: usize,
    /// The allocation her prompt was fitted under: the receipt carries it with the capture.
    pub(super) allocation: Option<crate::ai::provenance::AllocationReceipt>,
    /// What this prompt is expected to take (`expected_occupancy`).
    pub(super) expected: Option<std::time::Duration>,
    /// The camera views bound to this fit, when her stimulus is a camera: they travel beside the request.
    pub(super) frames: Option<FrameInputs>,
}

use continuum_engine::inference::llamacpp_adapter::frames::{seeing::{self, SeesFrames}, FrameInputs};

/// The lane one generation runs on, resolved once: the same handle admits it and dispatches it.
enum Lane {
    /// No camera view rides this turn: the adapter's own admitted verb.
    Text(Arc<dyn crate::ai::adapter::AIProviderAdapter>),
    /// Her views and the door of the lane they go through: this node's engine, or a peer that sees.
    Seeing(Arc<dyn SeesFrames>, FrameInputs),
}

impl Lane {
    /// `door` answers for the lane ([`seeing::door`]). A turn that carries views on a
    /// lane with no door is `SightUncarried`: nothing is sent without what she was to see, and no frame is acquired.
    fn resolved(
        adapter: Arc<dyn crate::ai::adapter::AIProviderAdapter>,
        frames: Option<FrameInputs>,
        model: &str,
        door: impl FnOnce(&Arc<dyn crate::ai::adapter::AIProviderAdapter>) -> Option<Arc<dyn SeesFrames>>,
    ) -> Result<Self, crate::ai::inference_error::InferenceError> {
        let Some(frames) = frames else { return Ok(Self::Text(adapter)) };
        match door(&adapter) {
            Some(door) => Ok(Self::Seeing(door, frames)),
            None => Err(crate::ai::inference_error::InferenceError::SightUncarried {
                lane: adapter.provider_id().to_owned(),
                model: model.to_owned(),
            }),
        }
    }

    async fn generate(
        self,
        request: TextGenerationRequest,
        terms: crate::ai::types::DispatchTerms,
        sink: tokio::sync::mpsc::UnboundedSender<crate::ai::adapter::GenerationChunk>,
    ) -> Result<TextGenerationResponse, crate::ai::inference_error::InferenceError> {
        match self {
            Self::Text(adapter) => adapter.generate_admitted(request, terms, sink).await,
            Self::Seeing(door, frames) => door.generate_admitted_seeing(request, frames, terms, sink).await,
        }
    }
}

/// The camera her turn was to look at closed before she saw it: the turn goes on, and the message that called her to look
/// says so. All she has read before that message is the engine's still.
pub(super) fn camera_closed(request: &mut TextGenerationRequest, at: Option<usize>) {
    const CLOSED: &str = "\n[the camera closed before you saw it]";
    let message = at.and_then(|at| request.messages.get_mut(at));
    continuum_base::probe!(class = "mind.sight.closed", request = %request.request_id, said = message.is_some(), "her camera closed before she saw it: the turn goes on without the picture");
    match message.map(|message| &mut message.content) {
        Some(MessageContent::Text(text)) => text.push_str(CLOSED),
        Some(MessageContent::Parts(parts)) => parts.push(ContentPart::Text { text: CLOSED.trim_start().to_owned() }),
        None => {}
    }
}

/// Lift the speed/latency cost of one generation off the adapter response — the
/// measured wall-clock + the prompt/completion token counts. The brain stamps this
/// onto its verdict [`Contribution`] so latency and throughput leave the mind on
/// the same path as the decision, and the settle loop folds it into the per-task
/// total. Token counts are 0 when the gateway omitted `usage` (older endpoints);
/// `latency_ms` is always present (the adapter times every request).
/// A mind's last generation, as the next work call's occupancy bound reads it.
#[derive(Debug, Clone, Copy)]
pub(super) struct TurnShape {
    pub(super) input: u32,
    pub(super) cached: u32,
    pub(super) output: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::adapter::GenerationChunk;
    use crate::ai::heuristic_adapter::HeuristicInferenceAdapter;
    use crate::ai::inference_error::InferenceError;
    use crate::ai::types::{ChatMessage, DispatchTerms, Think};
    use continuum_frame_block::{Acquired, CameraViews, FrameSource, Unacquired};
    use std::sync::Mutex;
    use uuid::Uuid;

    type Recorded = Arc<Mutex<Vec<TextGenerationRequest>>>;

    /// A view nobody may acquire in these tests: the door under test is a recorder, and a lane without one
    /// must refuse before it reaches a frame.
    struct Unleased;
    impl FrameSource for Unleased {
        fn acquire(&self, _: Uuid, _: Uuid) -> Result<Acquired, Unacquired> {
            panic!("a frame was acquired")
        }
    }

    /// The in-process door, standing in: it records what came through with views, and answers as a lane does.
    struct Door {
        seen: Mutex<Vec<(crate::ai::RequestId, FrameInputs)>>,
        answers: HeuristicInferenceAdapter,
    }

    #[async_trait::async_trait]
    impl SeesFrames for Door {
        async fn generate_admitted_seeing(
            &self,
            request: TextGenerationRequest,
            frames: FrameInputs,
            terms: DispatchTerms,
            sink: tokio::sync::mpsc::UnboundedSender<GenerationChunk>,
        ) -> Result<TextGenerationResponse, InferenceError> {
            self.seen.lock().expect("door record").push((request.request_id, frames)); // a poisoned record is a failed test
            crate::ai::adapter::DispatchTermsPolicy::generate_admitted(&self.answers, request, terms, sink).await
        }
    }

    /// A request with one camera view bound beside it, and the wire lane's record of what it was sent.
    fn seeing_turn() -> (TextGenerationRequest, FrameInputs, Arc<dyn crate::ai::adapter::AIProviderAdapter>, Recorded) {
        let (viewer, room) = (Uuid::from_u128(5), Uuid::from_u128(9));
        let mut request = TextGenerationRequest::mint(vec![ChatMessage::text("user", "what moved?")]);
        request.persona_id = Some(viewer.to_string()); // cold: a test builds its own request
        request.room_id = Some(room.to_string()); // cold: a test builds its own request
        let camera = CameraViews::new(viewer, room, vec![Box::new(Unleased) as Box<dyn FrameSource>].into());
        let frames = FrameInputs::attach_camera(&mut request, &camera, 0).expect("her own room's view binds"); // a failed setup fails the test
        let sent: Recorded = Arc::default();
        let wire = Arc::new(HeuristicInferenceAdapter::new().with_request_recorder(Arc::clone(&sent)));
        (request, frames, wire, sent)
    }

    // what this catches: a turn with views reaching the adapter's wire verb (where the views would be lost and
    // the turn answered blind), or the door being handed a different request or called twice.
    #[tokio::test]
    async fn views_go_through_the_door_once_with_the_request_they_were_bound_to() {
        let (request, frames, wire, sent) = seeing_turn();
        let door = Arc::new(Door { seen: Mutex::default(), answers: HeuristicInferenceAdapter::new() });
        let through: Arc<dyn SeesFrames> = Arc::<Door>::clone(&door);
        let lane = Lane::resolved(wire, Some(frames), "a-model", |_| Some(through)).expect("a lane with a door carries her views"); // a failed setup fails the test
        let id = request.request_id;
        let (sink, _chunks) = tokio::sync::mpsc::unbounded_channel();
        lane.generate(request, DispatchTerms::thinking(Think::ModelDefault), sink).await.expect("the door answers"); // a failed setup fails the test
        let seen = door.seen.lock().expect("door record"); // a failed setup fails the test
        assert_eq!(seen.iter().map(|(request, _)| *request).collect::<Vec<_>>(), vec![id]);
        assert!(sent.lock().expect("wire record").is_empty(), "the wire lane was sent a turn that carries views"); // a failed setup fails the test
    }

    // what this catches: a placement that moved her off the in-process engine after her view was bound turning
    // the turn into a text-only wire call, or leasing a frame for a lane that cannot carry it. `Unleased` panics
    // on any acquire, and the wire lane's record stays empty.
    #[tokio::test]
    async fn a_lane_with_no_door_refuses_before_a_frame_is_acquired_or_anything_is_sent() {
        let (_request, frames, wire, sent) = seeing_turn();
        let refused = Lane::resolved(wire, Some(frames), "a-model", |_| None).err();
        assert!(matches!(&refused, Some(InferenceError::SightUncarried { model, .. }) if model == "a-model"), "{refused:?}");
        assert!(sent.lock().expect("wire record").is_empty()); // a failed setup fails the test
    }

    // what this catches: a turn sent again after her camera closed that still reads as if she had been shown it, or
    // whose words before the look changed, so the engine reads her whole prompt again.
    #[test]
    fn a_closed_camera_is_said_where_she_was_called_to_look() {
        let words = vec![ChatMessage::text("system", "who she is"), ChatMessage::text("user", "what moved?")];
        let mut request = TextGenerationRequest::mint(words.clone()); // cold: a test compares with what it sent
        camera_closed(&mut request, Some(1));
        assert_eq!(request.messages[0], words[0]);
        assert_eq!(request.messages[1], ChatMessage::text("user", "what moved?\n[the camera closed before you saw it]"));
        camera_closed(&mut request, None);
        assert_eq!(request.messages.len(), 2);
    }

    // what this catches: a text turn asking the engine for a door it has no use for, or being refused for
    // lacking one.
    #[test]
    fn a_turn_without_views_takes_the_lane_as_it_is() {
        let (_request, _frames, wire, _sent) = seeing_turn();
        let lane = Lane::resolved(wire, None, "a-model", |_| panic!("the door was asked for a turn that carries no view"));
        assert!(matches!(lane, Ok(Lane::Text(_))));
    }
}
