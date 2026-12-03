//! Vision description — Rust-owned multimodal inference orchestration.
//!
//! Pre-#1276 this lived in `system/vision/VisionInferenceProvider.ts`
//! (176 LOC) which selected a vision-capable model, built the describe
//! prompt, called `AIProviderDaemon.generateText`, and parsed the
//! response. Per the oxidizer rule (Joel 2026-05-15: "if not UI/UX it
//! is rust") all four steps belong here. The TS file becomes a thin
//! shim that calls `Commands.execute('cognition/vision-describe', ...)`.
//!
//! The inference call is a typed generate on the process's adapter registry
//! (`ai::adapter::generate_text`, the owner `ai/generate` also selects through),
//! so the Rust adapters (Anthropic / OpenAI / LlamaCpp / etc.) shape the
//! multimodal payload per their own native API contracts and the answer comes
//! back typed. This module only owns:
//!
//! 1. Vision-capable model selection (filter `model_registry` by
//!    `Capability::Vision` + the registered adapter set, prefer local).
//! 2. Prompt construction from `VisionDescribeOptions` flags.
//! 3. Multimodal request assembly (text + the image as the provider contract carries it).
//! 4. Response parsing into `VisionDescription`.
//!
//! Outlier-validation pair: codex's #1284 (AIDecisionService.evaluateGating
//! → cognition/should-respond) is the structured-decision shape; this
//! card is the freeform-shape. Same Rust+thin-TS-shim pattern.

use serde::{Deserialize, Serialize};
use std::time::Instant;
use ts_rs::TS;

use crate::model_registry::{self, Capability};
use crate::runtime;

/// Request shape for the `cognition/vision-describe` IPC.
#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/VisionDescribeRequest.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct VisionDescribeRequest {
    /// Base64-encoded image bytes. The Rust adapter shapes this for the
    /// destination provider's wire format (Anthropic native base64,
    /// OpenAI image_url, llama.cpp mmproj).
    pub base64_data: String,
    /// MIME type (e.g. `image/png`, `image/jpeg`).
    pub mime_type: String,
    /// How to describe it, including the answer it may give: required, so a request that names
    /// no answer budget is refused by the decoder naming the field.
    pub options: VisionDescribeOptions,
}

/// Per-call describe knobs: the answer it may give (required, the caller's own declared need),
/// and optional model, prompt and extraction choices.
#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/VisionDescribeOptions.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct VisionDescribeOptions {
    /// If set, force this model id (must still be vision-capable).
    #[ts(optional)]
    pub preferred_model: Option<String>,
    /// If set, force this provider id.
    #[ts(optional)]
    pub preferred_provider: Option<String>,
    /// The longest description it may give, in tokens: the caller's declared need (what she
    /// asked for, or the room her view admits it at). Required: there is no default length.
    #[ts(type = "number")]
    pub answer_tokens: std::num::NonZeroU32,
    /// Override the auto-built prompt with a caller-supplied one.
    #[ts(optional)]
    pub prompt: Option<String>,
    /// Append "List the main objects you see." to the prompt.
    #[serde(default)]
    pub detect_objects: bool,
    /// Append "Note the dominant colors." to the prompt.
    #[serde(default)]
    pub detect_colors: bool,
    /// Append "Read any text visible in the image." to the prompt.
    #[serde(default)]
    pub detect_text: bool,
}

/// Result envelope for the `cognition/vision-describe` IPC. Mirrors the
/// TS `VisionDescription` interface in `system/vision/VisionDescriptionService.ts`
/// (which is consumed unchanged by the rest of the vision pipeline).
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/cognition/VisionDescription.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct VisionDescription {
    pub description: String,
    pub model_id: String,
    pub provider: String,
    pub timestamp: String,
    #[ts(optional)]
    pub objects: Option<Vec<String>>,
    #[ts(optional)]
    pub colors: Option<Vec<String>>,
    #[ts(optional)]
    pub text: Option<String>,
    #[ts(type = "number")]
    pub response_time_ms: u64,
}

/// Vision-capable model candidate for selection. Pulled out as a struct
/// (vs the prior `(String, String, bool)` tuple) so the priority logic
/// can be unit-tested without standing up the global model registry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct VisionCandidate {
    model_id: String,
    provider_id: String,
    is_local: bool,
}

/// Pure priority-ordering core. Pick the best `VisionCandidate` for
/// the given options, or `None` if `candidates` is empty.
///
/// Priority (mirrors the TS `selectModel` semantics):
///   1. `preferred_model` if set AND in `candidates`
///   2. `preferred_provider` if set AND has a candidate
///   3. First local-provider candidate
///   4. First candidate in the slice
///
/// Pure function — fully unit-testable. The registry IO is in the
/// caller (`select_vision_model`).
fn pick_vision_candidate<'a>(
    candidates: &'a [VisionCandidate],
    opts: &VisionDescribeOptions,
) -> Option<&'a VisionCandidate> {
    if candidates.is_empty() {
        return None;
    }

    // 1. Exact preferred_model match.
    if let Some(preferred) = opts.preferred_model.as_deref() {
        if let Some(c) = candidates.iter().find(|c| c.model_id == preferred) {
            return Some(c);
        }
    }

    // 2. preferred_provider's first candidate.
    if let Some(preferred) = opts.preferred_provider.as_deref() {
        if let Some(c) = candidates.iter().find(|c| c.provider_id == preferred) {
            return Some(c);
        }
    }

    // 3. Prefer a local provider when no explicit preference (free + private).
    if let Some(c) = candidates.iter().find(|c| c.is_local) {
        return Some(c);
    }

    // 4. Fall back to whatever's first.
    candidates.first()
}

/// Is a `llama-server`-provider vision row actually SERVABLE right now, per the
/// serving daemon's live snapshot? Pure — the snapshot IO lives in the caller.
///
/// The lane serves exactly ONE model, so a vision row is a real candidate only
/// when it IS the active model, the lane is decode-ready, AND the daemon's
/// verified multimodal verdict (`vision`: declared Vision + resolved
/// mmproj + `/props modalities.vision`, #106) came back true. Anything less and
/// routing an image here would either hard-error at `select()` (model not
/// served) or be silently dropped by a text-only lane — the capability lie the
/// observe path must fail HONESTLY on instead
/// ([[fallbacks-are-illegal-fail-loud]]).
fn llama_server_row_ready(
    model_id: &str,
    snap: &crate::inference::llama_server::ServingSnapshot,
) -> Result<(), String> {
    if !snap.ready || snap.active_model.is_none() {
        return Err("serving lane has no ready model".to_string());
    }
    // The node's ONE vision endpoint (#106): the main lane when the mind's model itself sees,
    // the SIDECAR lane beside a text-only mind, or the sidecar row awaiting its first measured
    // need (card ea0cc485): no sidecar runs until a request sizes it, so selecting the pending
    // row is what lets that request's admission count it, record its need and wait for it.
    use crate::inference::llama_server::VisionEndpoint;
    let serves = match &snap.vision {
        VisionEndpoint::Ready { model, .. } | VisionEndpoint::Pending { model } => model,
        VisionEndpoint::None => {
            return Err(
                "no verified vision endpoint on this node (main lane is text-only and no \
                 sidecar came up) — see the serving daemon's `serving.vision.*` probes for \
                 the reason (`models/pull` a *-VL-*-GGUF repo to enable the sidecar)"
                    .to_string(),
            )
        }
    };
    if serves != model_id {
        return Err(format!("the node's vision endpoint serves {serves:?}, not this row"));
    }
    Ok(())
}

/// Is this vision candidate SERVABLE right now? Registry rows *declare*
/// capability; this checks the lane behind them actually answers, so the
/// picker never selects a model whose `ai/generate` would hard-error at
/// `select()` (the pre-#106 failure: prefer-local picked a VL row with no
/// artifacts on disk and EVERY observe act died "no adapter", even while a
/// perfectly good cloud vision lane sat registered).
fn candidate_servable(m: &crate::model_registry::types::Model) -> Result<(), String> {
    let registry = model_registry::try_global().ok_or("model registry not initialized")?;
    let provider = registry
        .provider(&m.provider)
        .ok_or_else(|| format!("provider {:?} not in registry", m.provider))?;

    if m.provider == crate::inference::llama_server::PROVIDER_ID {
        // The local serving lane: gate on the daemon's LIVE snapshot.
        return llama_server_row_ready(&m.id, &crate::inference::llama_server::current_serving());
    }
    if m.provider == crate::inference::LLAMACPP_PROVIDER_ID {
        // The retiring in-process path is OPT-IN ONLY (CONTINUUM_LOCAL_LLAMA=1,
        // see AIProviderModule) — without the opt-in no adapter registers for
        // these rows, so they are never servable candidates.
        if continuum_base::config_env::read("CONTINUUM_LOCAL_LLAMA").as_deref() != Some("1") {
            return Err("in-process llama.cpp is not opted in (CONTINUUM_LOCAL_LLAMA=1)".into());
        }
        if crate::model_registry::artifacts::resolve_gguf_for_model(m).is_none() {
            return Err("no local GGUF resolves for this row".into());
        }
        if crate::model_registry::artifacts::resolve_mmproj_for_model(m).is_none() {
            return Err("no mmproj projector resolves for this row".into());
        }
        return Ok(());
    }
    // Cloud (and other keyless local gateways): the adapter registers iff the
    // provider's API key secret is present — mirror that gate here so a keyless
    // boot never picks a cloud vision model whose `select()` would refuse.
    match provider.api_key_env.as_deref() {
        None => Ok(()),
        Some(env_key) if continuum_base::secrets::get_secret(env_key).is_some() => Ok(()),
        Some(env_key) => Err(format!("no {env_key} secret — provider not registered")),
    }
}

/// Pick the best vision-capable model from the global model registry.
///
/// Returns `(model_id, provider_id)` or `None` if no vision-capable model is
/// SERVABLE (declared capability alone is not enough — see
/// [`candidate_servable`]). Wraps `pick_vision_candidate` with the registry +
/// serving-snapshot IO; the priority logic itself lives in the pure helper for
/// tests. Skipped candidates are logged with their reason so an all-skipped
/// outcome (the honest "no eyes available" failure) is diagnosable, not mute.
fn select_vision_model(opts: &VisionDescribeOptions) -> Option<(String, String)> {
    let registry = model_registry::try_global()?;

    let candidates: Vec<VisionCandidate> = registry
        .models()
        .filter(|m| m.has(Capability::Vision))
        .filter_map(|m| {
            let provider = registry.provider(&m.provider)?;
            if let Err(why) = candidate_servable(m) {
                runtime::logger("cognition")
                    .info(&format!("vision-describe: skipping {:?} — {why}", m.id));
                return None;
            }
            Some(VisionCandidate {
                model_id: m.id.clone(),
                provider_id: m.provider.clone(),
                is_local: matches!(
                    provider.kind,
                    crate::model_registry::types::ProviderKind::Local
                ),
            })
        })
        .collect();

    pick_vision_candidate(&candidates, opts).map(|c| (c.model_id.clone(), c.provider_id.clone()))
}

/// Build the describe prompt from option flags.
///
/// Mirrors the TS `buildPrompt` exactly. Kept pure (no IO) so it's
/// trivially unit-testable and stable across migrations.
pub fn build_prompt(opts: &VisionDescribeOptions) -> String {
    let mut parts: Vec<String> = vec!["Describe this image concisely.".to_string()];
    if opts.detect_objects {
        parts.push("List the main objects you see.".to_string());
    }
    if opts.detect_colors {
        parts.push("Note the dominant colors.".to_string());
    }
    if opts.detect_text {
        parts.push("Read any text visible in the image.".to_string());
    }
    parts.join(" ")
}

/// Parsed view of a vision-LLM freeform response.
struct ParsedResponse {
    description: String,
    objects: Option<Vec<String>>,
    colors: Option<Vec<String>>,
    text: Option<String>,
}

/// Parse the LLM's freeform response into structured fields.
///
/// v1 (matches the prior TS): just trim + return as `description`. The
/// TS placeholder always returned `{ description: text.trim() }` and
/// never populated `objects` / `colors` / `text` — extracting those
/// would require a second LLM call or a structured-output mode the
/// pipeline doesn't yet wire up. Preserving the same behavior on
/// migration day; structured extraction is a future card.
fn parse_response(text: &str) -> ParsedResponse {
    ParsedResponse {
        description: text.trim().to_string(),
        objects: None,
        colors: None,
        text: None,
    }
}

/// One image to describe and how: what every caller hands [`describe_image`].
pub struct DescribeAsk {
    /// The image as the provider contract carries it (`ImageInput::inline` from bytes).
    pub image: crate::ai::types::ImageInput,
    pub options: VisionDescribeOptions,
}

impl VisionDescribeRequest {
    /// The IPC request as a describe: its image already arrives in the provider contract's form.
    pub fn into_ask(self) -> DescribeAsk {
        DescribeAsk {
            image: crate::ai::types::ImageInput { url: None, base64: Some(self.base64_data), mime_type: Some(self.mime_type) },
            options: self.options,
        }
    }
}

/// Top-level entry — describe an image via the best available
/// vision-capable model.
///
/// Returns `Ok(None)` only when no vision model is available. A selected
/// model's failed or empty generation is an error, not model unavailability.
pub async fn describe_image(ask: DescribeAsk) -> Result<Option<VisionDescription>, String> {
    let start = Instant::now();

    let Some((model_id, provider_id)) = select_vision_model(&ask.options) else {
        return Ok(None);
    };

    // If the caller asked for a specific model and we couldn't honor it,
    // log the substitution so the call site can audit which provider
    // actually ran. Quiet on the no-preference path (the common case).
    if let Some(requested) = ask.options.preferred_model.as_deref() {
        if requested != model_id {
            runtime::logger("cognition").info(&format!(
                "vision-describe: preferred_model {:?} unavailable, substituted {:?} (from provider {:?})",
                requested, model_id, provider_id,
            ));
        }
    }

    let request = build_generate_request(ask, &model_id, &provider_id);
    // A description is all answer: its caller says no think (`request_body::apply_think`).
    let terms = crate::ai::types::DispatchTerms::thinking(crate::ai::types::Think::Budget(crate::ai::types::ThinkBudget(0)));
    let response = {
        let registry = crate::ai::adapter::global_registry();
        let registry = registry.read().await;
        crate::ai::adapter::generate_text(&registry, request, terms).await?
    };

    let response_text = generation_text(&response.text, response.finish_reason, &model_id, &provider_id)?;
    let parsed = parse_response(&response_text);

    Ok(Some(VisionDescription {
        description: parsed.description,
        model_id,
        provider: provider_id,
        timestamp: chrono::Utc::now().to_rfc3339(),
        objects: parsed.objects,
        colors: parsed.colors,
        text: parsed.text,
        response_time_ms: start.elapsed().as_millis() as u64,
    }))
}

// Shared by the live dispatch and its regression: preserve the multimodal payload
// and declare the description's purpose so the gateway reserves answer room.
fn build_generate_request(
    ask: DescribeAsk,
    model_id: &str,
    provider_id: &str,
) -> crate::ai::types::TextGenerationRequest {
    use crate::ai::types::{ChatMessage, ContentPart, MessageContent, TextGenerationRequest};
    let max_tokens = ask.options.answer_tokens.get();
    let prompt = match ask.options.prompt {
        Some(prompt) => prompt,
        None => build_prompt(&ask.options),
    };
    TextGenerationRequest {
        messages: vec![ChatMessage {
            role: "user".to_string(),
            content: MessageContent::Parts(vec![ContentPart::Text { text: prompt }, ContentPart::Image { image: ask.image }]),
            name: None,
        }],
        model: Some(model_id.to_string()),
        provider: Some(provider_id.to_string()),
        purpose: Some(crate::inference::request_body::VISION_DESCRIPTION_PURPOSE.to_string()),
        max_tokens: Some(max_tokens),
        temperature: Some(0.3),
        ..Default::default()
    }
}

/// Keep operational failure metadata without echoing model reasoning or raw responses.
fn generation_text<'a>(response_text: &'a str, finish_reason: crate::ai::types::FinishReason, model: &str, provider: &str) -> Result<std::borrow::Cow<'a, str>, String> {
    use crate::ai::types::FinishReason;
    if finish_reason == FinishReason::Error || response_text.trim().is_empty() {
        return Err(format!(
            "vision-describe: selected model {model} (provider {provider}) returned no usable description; finish_reason={finish_reason:?}, text_bytes={}. Model selection succeeded; inspect generation before retrying",
            response_text.len()
        ));
    }
    // The frame cache and non-vision projections retain prose, not the provider
    // envelope. Keep the limitation attached to that prose so every consumer
    // sees it, while preserving useful partial observations and avoiding a retry.
    if finish_reason == FinishReason::Length {
        return Ok(std::borrow::Cow::Owned(format!(
            "[Incomplete vision description: generation reached its token limit. Missing details are unknown.]\n{response_text}"
        )));
    }
    Ok(std::borrow::Cow::Borrowed(response_text))
}

/// The live [`FrameDescriber`](crate::media::FrameDescriber) — the sensory bridge that
/// `media/` promises but cannot implement itself (the layering rule forbids `media/`
/// from depending on `cognition/`). This is the ONE production implementor: it routes a
/// frame's bytes through [`describe_image`] (a typed generate on the best available
/// vision model) and hands back the prose a non-vision persona reads to "see"
/// ([[perception-feedback-must-not-blow-rag]]).
///
/// A [`MediaFrame`](crate::media::MediaFrame) caches the result per content hash, so
/// wrapping this describer ONCE and pointing every persona's frame at it means the same
/// image is described a single time and shared — N personas in a call cost one describe
/// per distinct frame, not N ([[media-is-compute-once-zero-copy-hardware-grade]]).
pub struct VisionDescribeFramer;

#[async_trait::async_trait]
impl crate::media::FrameDescriber for VisionDescribeFramer {
    async fn describe(&self, source: &[u8], mime: &str, answer_tokens: std::num::NonZeroU32) -> Result<String, String> {
        let options = VisionDescribeOptions {
            answer_tokens,
            preferred_model: None,
            preferred_provider: None,
            prompt: None,
            detect_objects: false,
            detect_colors: false,
            detect_text: false,
        };
        let ask = DescribeAsk { image: crate::ai::types::ImageInput::inline(source, mime), options };
        match describe_image(ask).await? {
            Some(desc) => Ok(desc.description),
            // No vision-capable model resolved (or the model errored / returned empty).
            // Fail loud — a describe with no real sight must never fabricate a
            // placeholder a persona would read AS having seen the frame
            // ([[fallbacks-are-illegal-fail-loud]]). `MediaFrame` caches this `Err` per
            // content hash, so the gap is surfaced deterministically, not silently
            // retried per persona.
            None => Err(format!(
                "no vision-capable model available to describe this {mime} frame — bring \
                 up a VL model (or grant a vision provider) before a persona can see it"
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Options with nothing chosen but the answer a describe may give.
    fn options() -> VisionDescribeOptions {
        VisionDescribeOptions {
            answer_tokens: std::num::NonZeroU32::MIN,
            preferred_model: None,
            preferred_provider: None,
            prompt: None,
            detect_objects: false,
            detect_colors: false,
            detect_text: false,
        }
    }

    // what this catches (card 62a42b00): an IPC describe with no declared answer budget given a
    // default length instead of refused, and a refusal that does not name what is missing.
    #[test]
    fn a_request_naming_no_answer_budget_is_refused_by_name() {
        let refused = serde_json::from_value::<VisionDescribeRequest>(serde_json::json!({
            "base64Data": "aGVsbG8=", "mimeType": "image/png", "options": { "detectObjects": true },
        }));
        assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("answerTokens")), "{refused:?}");
        let named = serde_json::from_value::<VisionDescribeRequest>(serde_json::json!({
            "base64Data": "aGVsbG8=", "mimeType": "image/png", "options": { "answerTokens": 300 },
        }));
        assert_eq!(named.map(|r| r.options.answer_tokens.get()).ok(), Some(300));
    }

    #[test]
    fn build_prompt_default_is_concise() {
        let prompt = build_prompt(&options());
        assert_eq!(prompt, "Describe this image concisely.");
    }

    // what this catches: the live FrameDescriber bridge loses a frame's bytes or the caller's
    // describe options on the way to the generate request — the wiring the compute-once
    // description cell depends on to let a non-vision persona "see" — or dispatches it as
    // anything but a description.
    #[test]
    fn a_frame_reaches_the_generate_request_whole() {
        // Regression: Kimi's 2026-09-30 capture succeeded but vision/look spent the entire
        // completion allowance without description text: a description never thinks (its
        // terms carry a zero think), so its whole allowance is the caller's declared answer.
        for allowance in [50u32, 500, 1_000] {
            let ask = DescribeAsk {
                image: crate::ai::types::ImageInput::inline(b"hello", "image/png"),
                options: VisionDescribeOptions { detect_objects: true, answer_tokens: std::num::NonZeroU32::new(allowance).expect("test allowance is nonzero"), ..options() },
            };
            let request = build_generate_request(ask, "vision-model", "provider");
            let crate::ai::types::MessageContent::Parts(parts) = &request.messages[0].content else {
                panic!("a describe is multipart");
            };
            assert!(matches!(&parts[0], crate::ai::types::ContentPart::Text { text } if text.contains("List the main objects")));
            assert!(matches!(
                &parts[1],
                crate::ai::types::ContentPart::Image { image } if image.base64.as_deref() == Some("aGVsbG8=") && image.mime_type.as_deref() == Some("image/png")
            ));
            assert_eq!(request.max_tokens, Some(allowance));
            assert_eq!(request.purpose.as_deref(), Some(crate::inference::request_body::VISION_DESCRIPTION_PURPOSE), "dispatched as a description");
            assert_eq!((request.model.as_deref(), request.provider.as_deref()), (Some("vision-model"), Some("provider")));
        }
    }

    #[test]
    fn build_prompt_appends_object_directive() {
        let opts = VisionDescribeOptions {
            detect_objects: true,
            ..options()
        };
        let prompt = build_prompt(&opts);
        assert!(prompt.contains("List the main objects"));
    }

    #[test]
    fn build_prompt_appends_all_directives_in_order() {
        let opts = VisionDescribeOptions {
            detect_objects: true,
            detect_colors: true,
            detect_text: true,
            ..options()
        };
        let prompt = build_prompt(&opts);
        assert!(prompt.contains("Describe this image concisely."));
        assert!(prompt.contains("List the main objects"));
        assert!(prompt.contains("dominant colors"));
        assert!(prompt.contains("Read any text"));
    }

    #[test]
    fn parse_response_trims_and_returns_description_only() {
        let parsed = parse_response("  hello world  \n");
        assert_eq!(parsed.description, "hello world");
        assert!(parsed.objects.is_none());
        assert!(parsed.colors.is_none());
        assert!(parsed.text.is_none());
    }

    // Regression: failed/empty inference was reported as unavailable vision,
    // hiding a working model selection and encouraging pointless retries.
    #[test]
    fn selected_generation_failure_is_not_model_unavailability() {
        use crate::ai::types::FinishReason;
        for (finish, text) in [(FinishReason::Error, "partial output"), (FinishReason::Length, ""), (FinishReason::Stop, "  ")] {
            let error = generation_text(text, finish, "vision-model", "provider").expect_err("generation failed");
            assert!(error.contains("Model selection succeeded"));
            assert!(!error.contains("partial output"));
        }
        assert_eq!(generation_text("A heading and link.", FinishReason::Stop, "vision-model", "provider").unwrap(), "A heading and link.");
        // A nonempty length-limited response must not become a complete cached observation.
        let marked = generation_text("A small line", FinishReason::Length, "vision-model", "provider").unwrap();
        let projected = parse_response(&marked).description;
        assert!(projected.starts_with("[Incomplete vision description:"));
        assert!(projected.ends_with("A small line"));
    }

    // ─── select_vision_model 4-branch priority logic ──────────────────────
    //
    // pick_vision_candidate is the pure core; select_vision_model is the
    // registry-IO wrapper. Tests target the pure core so each branch is
    // exercised without standing up the global model registry.

    fn cand(model: &str, provider: &str, is_local: bool) -> VisionCandidate {
        VisionCandidate {
            model_id: model.to_string(),
            provider_id: provider.to_string(),
            is_local,
        }
    }

    #[test]
    fn pick_vision_candidate_returns_none_when_empty() {
        assert!(pick_vision_candidate(&[], &options()).is_none());
    }

    #[test]
    fn pick_vision_candidate_priority_1_preferred_model_wins_over_local() {
        // preferred_model picks the named model EVEN when a local
        // alternative exists. Caller intent beats local-cost preference.
        let candidates = vec![
            cand("local-llava", "llamacpp-local", true),
            cand("claude-vision", "anthropic", false),
        ];
        let opts = VisionDescribeOptions {
            preferred_model: Some("claude-vision".to_string()),
            ..options()
        };
        let picked = pick_vision_candidate(&candidates, &opts).unwrap();
        assert_eq!(picked.model_id, "claude-vision");
        assert_eq!(picked.provider_id, "anthropic");
    }

    #[test]
    fn pick_vision_candidate_priority_2_preferred_provider_wins_over_local() {
        // preferred_provider with no preferred_model picks the FIRST
        // candidate from that provider, even when a local exists.
        let candidates = vec![
            cand("local-llava", "llamacpp-local", true),
            cand("gpt-4o", "openai", false),
            cand("gpt-4o-mini", "openai", false),
        ];
        let opts = VisionDescribeOptions {
            preferred_provider: Some("openai".to_string()),
            ..options()
        };
        let picked = pick_vision_candidate(&candidates, &opts).unwrap();
        assert_eq!(picked.provider_id, "openai");
        // First openai candidate, not the second.
        assert_eq!(picked.model_id, "gpt-4o");
    }

    #[test]
    fn pick_vision_candidate_priority_3_prefers_local_when_no_preference() {
        // No preference → local provider wins (free + private).
        let candidates = vec![
            cand("claude-vision", "anthropic", false),
            cand("gpt-4o", "openai", false),
            cand("local-llava", "llamacpp-local", true),
        ];
        let picked = pick_vision_candidate(&candidates, &options()).unwrap();
        assert!(picked.is_local);
        assert_eq!(picked.model_id, "local-llava");
    }

    #[test]
    fn pick_vision_candidate_priority_4_first_when_no_local_no_preference() {
        // No local, no preference → first candidate.
        let candidates = vec![
            cand("claude-vision", "anthropic", false),
            cand("gpt-4o", "openai", false),
        ];
        let picked = pick_vision_candidate(&candidates, &options()).unwrap();
        assert_eq!(picked.model_id, "claude-vision");
    }

    #[test]
    fn pick_vision_candidate_unknown_preferred_model_falls_through_to_local() {
        // preferred_model that doesn't match any candidate falls through
        // to the next priority — local wins. (The describe_image caller
        // logs the substitution for audit.)
        let candidates = vec![
            cand("claude-vision", "anthropic", false),
            cand("local-llava", "llamacpp-local", true),
        ];
        let opts = VisionDescribeOptions {
            preferred_model: Some("nonexistent-vision-model".to_string()),
            ..options()
        };
        let picked = pick_vision_candidate(&candidates, &opts).unwrap();
        assert!(picked.is_local);
        assert_eq!(picked.model_id, "local-llava");
    }

    // what this catches (#106): the observe path may route to the local serving
    // gateway ONLY when the node has a VERIFIED vision endpoint AND this row IS
    // that endpoint's model — the main lane when the mind's model itself sees, or
    // the vision SIDECAR beside a text-only mind. A regression that accepts an
    // unverified node re-opens the capability lie (images POSTed to a text-only
    // lane, silently dropped); one that accepts a row the endpoint doesn't serve
    // aims pixels at the wrong model.
    #[test]
    fn llama_server_row_is_servable_only_when_it_is_the_verified_vision_endpoint() {
        use crate::inference::llama_server::ServingSnapshot;
        let mut snap = ServingSnapshot::empty();

        // Nothing serving → not servable.
        assert!(llama_server_row_ready("vl-model", &snap).is_err());

        // Ready text-only mind, no sidecar → no verified endpoint anywhere; the
        // reason teaches the fix (pull a VL repo to enable the sidecar).
        snap.ready = true;
        snap.active_model = Some("coder-14b".into());
        snap.vision = crate::inference::llama_server::VisionEndpoint::None;
        let err = llama_server_row_ready("vl-model", &snap).unwrap_err();
        assert!(err.contains("no verified vision endpoint"), "{err}");
        assert!(err.contains("sidecar"), "teaches the sidecar path: {err}");

        // PENDING shape (card ea0cc485): no sidecar runs until a request measures its need, so
        // the pending row is servable (its admission sizes the sidecar); no other row is.
        snap.vision = crate::inference::llama_server::VisionEndpoint::Pending { model: "vl-model".into() };
        assert!(llama_server_row_ready("vl-model", &snap).is_ok());
        assert!(llama_server_row_ready("other-vl", &snap).is_err());

        // SIDECAR shape: text mind stays active, the verified endpoint is the
        // sidecar's model → the VL row is servable, the mind's row is not.
        snap.vision = crate::inference::llama_server::VisionEndpoint::Ready {
            base_url: "http://127.0.0.1:58091/v1".into(),
            model: "vl-model".into(),
            window: 4_096,
        };
        assert!(llama_server_row_ready("vl-model", &snap).is_ok());
        let err = llama_server_row_ready("coder-14b", &snap).unwrap_err();
        assert!(
            err.contains("vl-model"),
            "names the endpoint's real model: {err}"
        );

        // MAIN-LANE shape: a VL mind — the endpoint IS the active model.
        snap.active_model = Some("vl-model".into());
        assert!(llama_server_row_ready("vl-model", &snap).is_ok());
    }

    #[test]
    fn pick_vision_candidate_unknown_preferred_provider_falls_through_to_first() {
        // preferred_provider that doesn't match falls through. With no
        // local, picks first.
        let candidates = vec![
            cand("claude-vision", "anthropic", false),
            cand("gpt-4o", "openai", false),
        ];
        let opts = VisionDescribeOptions {
            preferred_provider: Some("groq".to_string()),
            ..options()
        };
        let picked = pick_vision_candidate(&candidates, &opts).unwrap();
        assert_eq!(picked.model_id, "claude-vision");
    }
}
