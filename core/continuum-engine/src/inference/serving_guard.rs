//! Serving guard — the pre-flight that GUARANTEES the local single-resident lane is
//! serving the model this request names before a generation is trusted, and refuses a
//! prompt that alone overflows the served slot (#175). Carved out of
//! `openai_adapter::generate_stream` (pure code-motion, 2026-09-03 — the S3b decompose:
//! that function was ~1.3k lines doing everything; each concern becomes a module named
//! for the concern, never the wire format). Behaviour-identical to the inline block.

use crate::ai::openai_adapter::OpenAICompatibleConfig;
use crate::ai::inference_error::{transport_diagnostic, InferenceError};

/// Only engine measurements may calibrate the persona's next prompt fit.
#[derive(Clone, Copy)]
pub(crate) enum PromptCount {
    Estimated(usize),
    Measured { prompt: usize, reply: u32 },
}

impl PromptCount {
    pub(crate) fn check(self, available: u32, provider: &str, caller: &str) -> Result<(), InferenceError> {
        if let Some(tokens) = prompt_alone_overflows_served(self.tokens(), available) {
            crate::inference::resource_admission::note_refused_prompt(tokens.min(u32::MAX as usize) as u32);
            return Err(self.overflow(available, provider, caller));
        }
        Ok(())
    }

    fn tokens(self) -> usize {
        match self {
            Self::Estimated(n) => n,
            Self::Measured { prompt, reply } => prompt.saturating_add(reply as usize),
        }
    }

    fn overflow(self, available: u32, provider: &str, caller: &str) -> InferenceError {
        match self {
            // Capacity fitting calibrates PROMPT density. Reply tokens participate
            // in admission, but must never inflate that density or shrink the
            // reported physical window: the fitter reserves the reply separately.
            Self::Measured { prompt, .. } => match u32::try_from(prompt) {
                Ok(requested) => InferenceError::ContextExceeded { requested, available },
                Err(_) => InferenceError::Protocol("measured prompt exceeds the capacity receipt's token range".into()),
            },
            Self::Estimated(tokens) => InferenceError::Transient(format!(
                "{provider}: refusing to generate — prompt ~{tokens} tokens ≥ the served per-slot \
                 window of {available} (caller: {caller}). Sending it would 500 and POISON the shared \
                 slot for every later request; fit the prompt to the served window (#175)."
            )),
        }
    }
}

fn prompt_quote_request(
    builder: &reqwest::RequestBuilder,
    patience: std::time::Duration,
) -> Result<reqwest::Request, String> {
    let mut request = builder.try_clone()
        .ok_or("prompt token quote requires a replayable request")?
        .build().map_err(|e| format!("prompt token quote request: {}", transport_diagnostic(&e)))?;
    // Reuse the actual selected endpoint and authorization, including dedicated
    // vision lanes. Never consult a different lane or load a second projector.
    let path = format!("{}/input_tokens", request.url().path().trim_end_matches('/'));
    request.url_mut().set_path(&path);
    *request.timeout_mut() = Some(patience);
    Ok(request)
}

fn quoted_input_tokens(value: &serde_json::Value) -> Result<usize, String> {
    value.get("input_tokens").and_then(|v| v.as_u64())
        .and_then(|n| usize::try_from(n).ok()).filter(|n| *n > 0)
        .ok_or_else(|| "prompt token quote omitted a positive input_tokens count".to_string())
}

/// Price the exact finalized wire body with the selected engine's template and
/// tokenizer/projector. No generation, persistent cache, or guessed per-image allowance.
/// A failed quote is explicit: an estimate cannot certify the finalized prompt fits.
pub(crate) async fn quote_prompt(
    client: &reqwest::Client,
    builder: &reqwest::RequestBuilder,
    patience: std::time::Duration,
) -> Result<usize, String> {
    let request = prompt_quote_request(builder, patience)?;
    let response = client.execute(request).await
        .map_err(|e| format!("prompt token quote failed: {}", transport_diagnostic(&e)))?;
    if !response.status().is_success() {
        return Err(format!("prompt token quote refused with HTTP {}; prompt cost is unknown", response.status()));
    }
    let value = response.json::<serde_json::Value>().await
        .map_err(|e| format!("invalid prompt token quote: {}", transport_diagnostic(&e)))?;
    quoted_input_tokens(&value)
}

/// Why a generation was refused when the requested model is not guaranteed resident, said
/// in the words the caller needs to act on. THREE distinct situations reach this point and
/// only one of them is a fault:
///
/// | snapshot | meaning | caller should |
/// |---|---|---|
/// | never reconciled | core is still starting; nobody has looked yet | retry |
/// | reconciled, `active_model == None` | a lane is being torn down / rebuilt | retry |
/// | `active_model == Some(other)` | a DIFFERENT model is resident | NOT retry |
///
/// Both retry-able cases used to print the fault sentence. The cost is measured twice:
/// 116 false alarms over three days from the startup case (#350), and then — after that
/// split shipped — three citizens taking the same fault sentence 59 seconds into a #175
/// wedge self-heal that completed normally. `ServingSnapshot::empty()` is published by the
/// daemon on EVERY teardown (no servable plan, a re-home, a wedge relaunch), so `<none>` is
/// the ordinary appearance of a lane in transition, not evidence of breakage.
///
/// Pure by construction: takes the snapshot and the latch as arguments rather than reading
/// the process-global `SERVING_STATE`/`FIRST_RECONCILE`, so all three branches are testable
/// without a set-once global that would make test order load-bearing
/// ([[a-process-global-read-inside-a-decision-makes-tests-order-dependent]]).
/// Does `snap` GUARANTEE that the local single-resident gateway will answer as `model`?
///
/// The gateway serves ONE resident model and answers every request as that model whatever
/// the request's `model` field says, so "guaranteed" means the daemon has PUBLISHED that
/// this exact model is the live one — on the main lane, or on the verified #106 vision
/// sidecar (whose `/props` the daemon checked before publishing `vision_ready`).
///
/// One predicate, two readers: the pre-flight guard below and the post-wait re-check. Written
/// out once so the two can never drift into disagreeing about what "serving our model" means.
pub(crate) fn snapshot_guarantees(
    snap: &crate::inference::llama_server::ServingSnapshot,
    model: &str,
) -> bool {
    snap.ready
        && (snap.active_model.as_deref() == Some(model)
            || (snap.vision_ready && snap.vision_model.as_deref() == Some(model)))
}

/// Is refusing POINTLESS to wait out — i.e. has the daemon SETTLED on a different model?
///
/// A failed guarantee is one of two very different situations, and only one of them is
/// terminal:
///
/// - **Settled mismatch** — some other model is ready and active. The daemon has made its
///   choice; waiting cannot change it, and residency arbitration is the serving layer's job
///   (#109), never a generate's. Refuse immediately and loudly.
/// - **Transition** — no model is resident (`empty()`, published on EVERY teardown: no
///   servable plan, a re-home, a #175 wedge relaunch), or a lane is up but not yet decode-
///   ready. Nothing has failed; the lane is simply mid-flight and comes back on its own.
///
/// Measured 2026-08-07: a wedge self-heal flipped the snapshot not-ready at +374s and the
/// daemon republished ready at +436s — a 62-second window. Three citizens' turns landed
/// inside it and were refused outright, 9 seconds before the lane came back. The self-tick
/// readiness gate (#350) cannot cover this: it reads the snapshot BEFORE a deliberation that
/// takes tens of seconds, so a teardown starting mid-deliberation always outruns it. The gate
/// stops a turn that was doomed at its start; this stops one that was overtaken in flight.
pub(crate) fn settled_on_another_model(
    snap: &crate::inference::llama_server::ServingSnapshot,
) -> bool {
    snap.is_live()
}

pub(crate) fn unguaranteed_model_refusal(
    provider: &str,
    model: &str,
    snap: &crate::inference::llama_server::ServingSnapshot,
    served_before: bool,
) -> String {
    if !served_before {
        return format!(
            "{provider}: serving daemon has not completed its first reconcile yet (core is \
             still starting) — model '{model}' cannot be guaranteed until it does. This is \
             STARTUP, not a serving fault: it clears on its own, typically within seconds, \
             and the caller should retry rather than treat the lane as broken."
        );
    }
    let Some(active) = snap.active_model.as_deref() else {
        return format!(
            "{provider}: no model is resident right now (the serving daemon is between \
             lanes — a re-home or a self-healing relaunch), so model '{model}' cannot be \
             guaranteed. This is a serving TRANSITION, not a fault: it clears when the next \
             reconcile publishes a ready lane, and the caller should retry rather than \
             treat the lane as broken."
        );
    };
    format!(
        "{provider}: model '{model}' is not the active served model (serving: {active}, \
         ready: {}); the serving daemon owns which single model is resident — refusing to \
         generate against an unguaranteed model",
        snap.ready
    )
}

/// #175 overflow backstop: does this request body's PROMPT ALONE meet/exceed the served
/// per-slot window? Returns `Some(estimated_prompt_tokens)` when it does — the
/// unambiguous overflow that (with context-shift off) 500s AND poisons the slot for
/// every later request, so the caller must refuse to send rather than take the shared
/// lane down. `served_window == 0` (window unknown, e.g. mid-relaunch) → `None` (never
/// block on an unknown budget). Text uses the deliberation budget's estimate — the same heuristic as
/// the `serving.ctx_overshoot` alarm; we only trip on prompt-alone-overflows so a
/// legitimately-budgeted request (which always leaves reply headroom) is never blocked.
pub(crate) fn prompt_alone_overflows_served(
    prompt_tokens: usize,
    served_window: u32,
) -> Option<usize> {
    if served_window == 0 {
        return None;
    }
    (prompt_tokens >= served_window as usize).then_some(prompt_tokens)
}

/// The text estimate of a chat body's prompt — the overflow guard above, the
/// `serving.ctx_overshoot` alarm, and the tripped-bound prefill measurement
/// (`prefill_rate::observe_bound`) all size the same prompt; they must size it the same
/// way, using the same text unit as deliberation. Multipart content must not make
/// its text disappear. This is a text lower bound for media-bearing requests;
/// encoded image bytes are NOT text tokens and require model-specific pricing.
pub(crate) fn approx_prompt_tokens(body: &serde_json::Value) -> usize {
    use continuum_base::token_estimate::estimate_guard_tokens;
    body.get("messages")
        .and_then(|m| m.as_array())
        .map(|msgs| {
            msgs.iter()
                .filter_map(|m| m.get("content"))
                .map(|content| {
                    if let Some(text) = content.as_str() {
                        return estimate_guard_tokens(text);
                    }
                    content.as_array().map(|parts| {
                        // Sum bytes before converting units: splitting a text
                        // into many short parts must not round its cost to zero.
                        let bytes = parts.iter()
                            .filter(|part| part.get("type").and_then(|t| t.as_str()) == Some("text"))
                            .filter_map(|part| part.get("text").and_then(|t| t.as_str()))
                            .map(str::len)
                            .sum::<usize>();
                        bytes / continuum_base::token_estimate::GUARD_CHARS_PER_TOKEN
                    }).unwrap_or(0) // unwrap_or: absent/non-text content has no text cost; media pricing is separate.
                })
                .sum::<usize>()
        })
        .unwrap_or(0) // unwrap_or: no messages array = nothing to prefill; 0 is the honest estimate
}

/// The window a request for `model` is admitted against: the sidecar's own when it routes there,
/// else the main lane's.
fn admission_window(snap: &crate::inference::llama_server::ServingSnapshot, model: &str) -> u32 {
    match snap.sidecar_window_for(model) {
        Some(sidecar) => sidecar,
        None => snap.served_context_window,
    }
}

/// The pre-flight guard as one call. `Ok(())` = the lane guarantees `model` (or this
/// adapter is not a single-resident gateway / runs a dedicated lane); `Err` = the refusal
/// the turn surfaces. Measured overflow carries capacity fields for
/// the existing corrective refit; estimates never become calibration evidence.
/// `caller` names the requester for an estimated overflow refusal.
pub(crate) async fn guard_resident_model(
    cfg: &OpenAICompatibleConfig,
    dedicated_lane: bool,
    model: &str,
    turn_bound: Option<std::time::Duration>,
    prompt_count: PromptCount,
    caller: &str,
) -> Result<(), InferenceError> {
    // Pre-flight the single-resident gateway: GUARANTEE our model is the one
    // actually serving before we trust a generation. The local gateway
    // (llama-server) serves ONE resident model, fixed at process launch, and
    // answers EVERY request as that model regardless of the request's `model`
    // field — so generating while a DIFFERENT model (or none) is live silently
    // returns the wrong brain (the bug that would haunt us). Crucially,
    // switching the served model is a *process relaunch* the
    // ServingDaemonModule owns (Contract A `inference::llama_server`); an
    // adapter must NEVER drive that load from inside a generate — relaunching
    // would kill the GPU-warm server out from under every other persona on the
    // shared gateway. So this guard is READ-ONLY: consult the daemon's
    // published serving snapshot (a `watch` borrow, no probe) and refuse to
    // generate unless OUR model is the READY, ACTIVE one. A mismatch is a loud
    // failure naming the cause, never a silent wrong-model answer
    // ([[fallbacks-are-illegal-fail-loud]]). Bringing the right model up — and
    // cross-persona residency arbitration on the shared gateway — is the
    // serving layer's job (#109), not this gate.
    // A dedicated lane (eval's EphemeralServingLane) is its OWN authority:
    // launched with exactly this model and confirmed HTTP-ready at spawn, so
    // the GLOBAL serving snapshot (which only knows the living persona lane) is
    // the wrong thing to consult. Skip the guard for a lane we own.
    if cfg.single_resident_model && !dedicated_lane {
        let snap = crate::inference::llama_server::current_serving();
        // The snapshot guarantees TWO residencies: the main lane's active
        // model, and (when published) the verified vision endpoint's model —
        // the #106 sidecar lane beside a text-only mind. A request for the
        // sidecar's model is exactly as guaranteed as one for the active
        // model (the daemon verified its `/props` before publishing), and
        // `endpoints_for_model` (via `route_now`) routes it to `vision_base_url`.
        let mut snap = snap;
        // The vision row the daemon brings up once a request measures its need: a TRANSITION
        // this request's own admission started (`vision_admission`), waited out until the
        // sidecar serves it, within the request's own bound, never refused as another model.
        if !snapshot_guarantees(&snap, model) && snap.vision_pending.as_deref() == Some(model) {
            let bound = crate::inference::turn_bound::effective_bound(
                crate::inference::llama_server::DEFAULT_SERVING_WAIT,
                turn_bound,
            );
            if let Some(served) =
                crate::inference::llama_server::await_serving_where(bound, |s| snapshot_guarantees(s, model)).await
            {
                snap = served;
            }
        }
        if !snapshot_guarantees(&snap, model) && !settled_on_another_model(&snap) {
            // A TRANSITION, not a fault — wait it out instead of failing the turn.
            // `await_ready_serving` is the daemon's own readiness signal (the same
            // `watch` it publishes): a push, not a poll, so this returns the instant the
            // relaunch lands and costs nothing while it waits. It is the mechanism the
            // boot gate, the eval lane, the embedder and the genome teacher all already
            // wait on; this seam was the one that refused instead.
            //
            // Budget is `DEFAULT_SERVING_WAIT` (= READY_TIMEOUT + 30s) on purpose: it is
            // DERIVED from the spawner's own load budget, so this can never declare a
            // failure before the daemon has exhausted its legitimate window to produce a
            // lane. Fail LOUD, not FAST. Bounded, so a lane that never returns still ends
            // as a named refusal rather than a hung generate.
            let started = std::time::Instant::now();
            let settled = crate::inference::llama_server::await_ready_serving(
                crate::inference::llama_server::DEFAULT_SERVING_WAIT,
            )
            .await;
            if let Some(s) = settled {
                snap = s;
            }
            // Carry the daemon's own stated degradation on the probe: an
            // unresolved wait with NO reason is "polling slop" a reader must go
            // spelunking to explain, while `degraded=` names the killer in the
            // stream itself (2026-08-15: every turn of a round waited here for
            // 120s each while serving/status knew the exact cause — a failed
            // decode smoke-probe — and nothing surfaced it).
            let degraded = snap.degraded_reason.as_deref().unwrap_or(""); // unwrap_or: a daemon that states no degradation has none to carry on the probe
            continuum_base::probe!(
                class = "inference.awaiting_serving_transition",
                provider = cfg.provider_id.as_str(),
                wanted = model,
                waited_ms = started.elapsed().as_millis() as u64,
                served_before = crate::inference::llama_server::has_reconciled(),
                resolved = snapshot_guarantees(&snap, model),
                degraded = degraded, // whole: a byte slice at 200 could split a multi-byte char and panic
                "no lane was resident at pre-flight (serving transition) — waited on the \
                 daemon's readiness signal rather than failing the turn"
            );
        }
        if !snapshot_guarantees(&snap, model) {
            return Err(unguaranteed_model_refusal(
                &cfg.name,
                model,
                &snap,
                crate::inference::llama_server::has_reconciled(),
            ).into());
        }
        // #175 universal overflow backstop: REFUSE (never send) a prompt that alone
        // exceeds the served per-slot window. With context-shift OFF the server 500s
        // "Compute error" on overflow AND the fault POISONS the slot, so every LATER
        // request 500s too — one oversized prompt from ANY caller (a persona turn, a
        // dream distillation, an eval) takes the whole shared lane down until a
        // restart (the wedge storm this task chased). The persona deliberation path
        // already fits its prompt to the live window; this is the chokepoint backstop
        // for the ~10 OTHER callers that build their own prompts (dream_consolidation,
        // validate_response, …), which the persona-scoped overshoot
        // WARN below never covered. A refused request fails LOUD naming the caller and
        // never reaches llama_decode, so the slot stays healthy. Threshold is PROMPT
        // ALONE ≥ window for estimates. Exact engine measurements additionally
        // reserve the explicit reply allowance; their refusal reports prompt
        // tokens and the full window so the existing fitter can recalibrate.
        // [[fallbacks-are-illegal-fail-loud]] [[llama-compute-error-wedge-is-per-slot-context-overflow]]
        // Against the window of the lane the request reaches: the sidecar's own for a request
        // routed to it, never the main lane's (which once admitted a sidecar prompt against the
        // persona lane's far larger window).
        prompt_count.check(admission_window(&snap, model), &cfg.name, caller)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (card ea0cc485): a request routed to the vision sidecar admitted against
    // the MAIN lane's window (a 1,536-token sidecar took a 2,000-token prompt because the persona
    // lane serves 32k), and a main-lane request admitted against the sidecar's.
    #[test]
    fn a_sidecar_request_is_checked_against_the_sidecars_window() {
        let snap = crate::inference::llama_server::ServingSnapshot {
            active_model: Some("mind".into()),
            ready: true,
            served_context_window: 32_768,
            vision_ready: true,
            vision_base_url: Some("http://127.0.0.1:58091/v1".into()),
            vision_model: Some("eyes".into()),
            vision_context_window: Some(1_536),
            ..crate::inference::llama_server::ServingSnapshot::empty()
        };
        assert_eq!(admission_window(&snap, "eyes"), 1_536);
        assert_eq!(admission_window(&snap, "mind"), 32_768);
        assert!(PromptCount::Measured { prompt: 1_500, reply: 500 }.check(admission_window(&snap, "eyes"), "p", "c").is_err());
    }

    // what this catches: the M5, 2026-11-11 16:13Z (#5947): Benchy's 22,949-token prompt with
    // the reply sized from her 136,517 grant fits that grant, and only the lane's equal share
    // (524,285 / 5 = 104,857) refuses it. An admitted request is checked against her grant;
    // checked against the share too, every act whose grant passed the share was refused.
    #[test]
    fn an_admitted_request_fits_its_grant_even_where_the_share_would_refuse_it() {
        let (grant, share) = (136_517, 104_857);
        // `>=` refuses, as the engine does (`n_tokens >= n_ctx`): fitting leaves one token free.
        let measured = PromptCount::Measured { prompt: 22_949, reply: grant - 22_949 - 1 };
        assert_eq!(measured.check(grant, "p", "Benchy"), Ok(()), "within her grant: admitted");
        assert_eq!(
            measured.check(share, "p", "Benchy"),
            Err(InferenceError::ContextExceeded { requested: 22_949, available: share }),
            "the share alone refuses it: why an admitted request must not also be held to it"
        );
        let full = PromptCount::Measured { prompt: 22_949, reply: grant - 22_949 };
        assert!(full.check(grant, "p", "Benchy").is_err(), "filling her grant to the last token: refused, as the engine would");
    }

    #[test]
    fn refuses_measured_prompt_and_reply_overflow_without_pricing_base64_as_text() {
        let measured = PromptCount::Measured { prompt: 1319, reply: 128 }.overflow(1024, "fixture", "persona");
        assert!(matches!(measured, InferenceError::ContextExceeded { requested: 1319, available: 1024 }));
        // what this catches: Atlas on the M5 (0b2854327): 139,007 counted tokens sent against a
        // 40,282 grant. Checked against her window, the exact count refuses typed with the count.
        let over = PromptCount::Measured { prompt: 139_007, reply: 2_000 }.check(40_282, "p", "Atlas");
        assert_eq!(over, Err(InferenceError::ContextExceeded { requested: 139_007, available: 40_282 }), "over her grant: the exact count, typed");
        assert!(!measured.is_retryable_unchanged(), "measured overflow must refit, not replay");
        let estimated = PromptCount::Estimated(1319).overflow(1024, "fixture", "persona");
        assert!(matches!(estimated, InferenceError::Transient(_)), "a text estimate is not a provider measurement");
        if let Ok(too_large) = usize::try_from(u64::from(u32::MAX) + 1) {
            assert!(matches!(PromptCount::Measured { prompt: too_large, reply: 0 }.overflow(1024, "fixture", "persona"),
                InferenceError::Protocol(_)), "unrepresentable counts must not be silently clamped");
        }
        let with_reply = PromptCount::Measured { prompt: 900, reply: 200 };
        assert_eq!(prompt_alone_overflows_served(with_reply.tokens(), 1024), Some(1100));
        assert!(matches!(with_reply.overflow(1024, "fixture", "persona"),
            InferenceError::ContextExceeded { requested: 900, available: 1024 }));
        let body = |chars: usize| serde_json::json!({ "messages": [{ "role": "user", "content": "x".repeat(chars) }] });
        // Same estimate as deliberation: 48000 bytes / 3 vs an 8000-token slot.
        assert_eq!(
            prompt_alone_overflows_served(approx_prompt_tokens(&body(48_000)), 8_000),
            Some(16_000),
            "prompt alone over the window must be refused"
        );
        // ~5333 tokens vs an 8000 slot → fits (room for the prompt + a reply).
        assert_eq!(
            prompt_alone_overflows_served(approx_prompt_tokens(&body(16_000)), 8_000),
            None
        );
        // Window unknown (mid-relaunch) → never block, whatever the prompt size.
        assert_eq!(
            prompt_alone_overflows_served(approx_prompt_tokens(&body(48_000)), 0),
            None
        );
        // No messages array → nothing to overflow.
        assert_eq!(
            prompt_alone_overflows_served(approx_prompt_tokens(&serde_json::json!({})), 8_000),
            None
        );
        // Regression #4592: adding image_url parts cannot erase accompanying
        // instructions from the guard; base64 size must not be priced as text.
        let multipart = serde_json::json!({"messages":[{"role":"user","content":[
            {"type":"text","text":"x".repeat(24_001)},
            {"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}},
            {"type":"text","text":"x".repeat(23_999)}
        ]}]});
        assert_eq!(approx_prompt_tokens(&multipart), approx_prompt_tokens(&body(48_000)));
        assert_eq!(prompt_alone_overflows_served(approx_prompt_tokens(&multipart), 8_000), Some(16_000));
        // The quote must preserve the final template options, media, and auth,
        // and target the same lane. It must not mutate the generation builder.
        let client = reqwest::Client::new();
        let encoded = serde_json::to_vec(&multipart).unwrap();
        let builder = client.post("http://127.0.0.1:1234/v1/chat/completions")
            .header("Authorization", "Bearer test-only").body(encoded.clone());
        let patience = std::time::Duration::from_secs(7);
        let quote = prompt_quote_request(&builder, patience).unwrap();
        assert_eq!(quote.url().as_str(), "http://127.0.0.1:1234/v1/chat/completions/input_tokens");
        assert_eq!(quote.headers()["Authorization"], "Bearer test-only");
        assert_eq!(quote.body().unwrap().as_bytes().unwrap(), encoded);
        assert_eq!(quote.timeout(), Some(&patience));
        assert_eq!(builder.build().unwrap().url().path(), "/v1/chat/completions");
        assert_eq!(quoted_input_tokens(&serde_json::json!({"input_tokens":1319})).unwrap(), 1319);
        for invalid in [serde_json::json!({}), serde_json::json!({"input_tokens":-1}),
            serde_json::json!({"input_tokens":0}), serde_json::json!({"input_tokens":"1319"})] {
            assert!(quoted_input_tokens(&invalid).is_err());
        }
    }
}
