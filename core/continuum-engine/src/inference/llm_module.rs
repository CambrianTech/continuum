//! `inference-llm` PR-1: typed wire shapes for the local-LLM
//! generation module. Per MODULE-CATALOG §II `inference-llm`.
//!
//! The module itself (composition → tokenizer → llama.cpp invoke →
//! token stream + reprojection metadata) lands in PR-2/PR-3. PR-1
//! ships the typed event surface so:
//!
//! - Producers (persona-cognition) can emit `InferenceRequest` per
//!   the canonical shape
//! - Consumers (sentinel-observer, VDD harness, audit-recorder)
//!   can subscribe to `InferenceComplete` / `FirstTokenEmitted` /
//!   `ResidencyFault` and start building against the wire today
//! - Downstream PRs land the inference engine itself against this
//!   already-frozen contract
//!
//! Same slice shape as the genome (#1346) and recall (#1366) PR-1s:
//! pure data + serde + ts-rs exports + tests pinning every wire
//! invariant. No I/O, no async, no traits.
//!
//! ## What PR-1 ships
//!
//! - `InferenceRequest` — `[InferenceRequest]` subscription event;
//!   carries persona + composition_plan + prompt + budget + sampling
//! - `InferenceComplete` — emission; carries persona + request id +
//!   completion tokens + finish reason + elapsed_ms + tokens
//! - `FirstTokenEmitted` — emission for time-to-first-token
//!   observability
//! - `ResidencyFault` — emission when inference would need a
//!   not-currently-resident page; sentinel learns from these
//! - `FinishReason` enum (Stop / MaxTokens / StopSequence / Error)
//! - `SamplingParams` struct (temperature, top_p, top_k,
//!   repeat_penalty)
//! - `GenerationBudget` struct (max_tokens, max_duration_ms)
//! - `RequestId` (the one generation id, `ai::types`) for typed request
//!   correlation across the four events
//! - `CompositionPlan` opaque stub — the composer module owns the
//!   full shape; PR-1 ships a typed reference so InferenceRequest
//!   compiles
//!
//! ## What PR-1 does NOT ship (PR-2 / PR-3)
//!
//! - `InferenceLlmModule` ServiceModule impl — PR-2
//! - Tokenizer + composition-plan-to-tokens translation — PR-3
//! - llama.cpp invocation + token streaming — PR-3
//! - Reprojection metadata emission — PR-3 or separate
//! - Bus wiring + Runtime registration — PR-2/PR-3
//! - InferenceLlmCandidateSource (consumes DAR recall to build
//!   composition plans) — that's a recall-side PR for later

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::inference::page_ref::{ArtifactId, PageRef};
use crate::ai::RequestId;
use crate::identity::PeerId;

// ─── ID newtype ─────────────────────────────────────────────────

// ─── Composition plan stub ──────────────────────────────────────

/// Opaque reference to a composition plan. The composer module
/// (MODULE-CATALOG §II `composer`, not yet built) will own the
/// full shape with LoRA stacking order + per-artifact weights +
/// KV cache references. PR-1 ships a content-addressed reference
/// so InferenceRequest compiles + downstream consumers can wire
/// to it today.
///
/// Wire form: a UUID string (artifact id of the composition plan
/// blob). Transparent serde — TS consumers see a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(transparent)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/CompositionPlan.ts",
    type = "string"
)]
pub struct CompositionPlan(pub ArtifactId);

// ─── Sampling + budget ──────────────────────────────────────────

/// Sampling parameters for the LLM generation. The defaults match
/// llama.cpp's sensible-baseline values for chat-style generation;
/// caller overrides per-request.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/SamplingParams.ts"
)]
pub struct SamplingParams {
    /// Sampling temperature. 0.0 = greedy; 1.0 = neutral; > 1.0 =
    /// more diverse. Llama.cpp default 0.8.
    pub temperature: f32,
    /// Nucleus sampling cutoff. Keep tokens whose cumulative
    /// probability ≥ top_p. 1.0 disables. Llama.cpp default 0.95.
    pub top_p: f32,
    /// Top-K sampling cutoff. Keep only top K candidates; 0 = all.
    /// Llama.cpp default 40.
    #[ts(type = "number")]
    pub top_k: u32,
    /// Repeat penalty. >1.0 penalizes repeated tokens. Llama.cpp
    /// default 1.1. Windowed — only scans the last `repeat_last_n`
    /// tokens.
    pub repeat_penalty: f32,
    /// How many trailing tokens `repeat_penalty` scans. Llama.cpp
    /// default is 64, but a repetition loop whose repeat span (a code
    /// block + a paragraph + the block again) is wider than 64 slips
    /// through that window entirely (#181). Widen it here so the mild
    /// windowed penalty actually covers a full loop span. 0 = disabled.
    #[ts(type = "number")]
    pub repeat_last_n: u32,
    /// Unwindowed repetition guard: penalizes a token by how often it
    /// has appeared across the ENTIRE generation, regardless of gap —
    /// so a block re-emitted many times is penalized even when the
    /// windowed `repeat_penalty` misses it (#181). 0.0 = disabled.
    /// Honored by llama.cpp-family gateways; ignored by the in-process
    /// Candle backend and cloud OpenAI-compat providers.
    pub frequency_penalty: f32,
}

impl Default for SamplingParams {
    fn default() -> Self {
        Self {
            temperature: 0.8,
            top_p: 0.95,
            top_k: 40,
            repeat_penalty: 1.1,
            // Anti-loop resilience floor (#181): a widened window + a
            // gentle unwindowed penalty. Conservative substrate defaults
            // — the same layer `repeat_penalty: 1.1` lives in, overridable
            // per-model when #76 (per-model sampling on the Model row) lands.
            repeat_last_n: 320,
            frequency_penalty: 0.3,
        }
    }
}

/// Resource budget for a generation. Mirrors the spec's
/// "InferenceRequest takes a budget" requirement; the inference
/// engine honors both ceilings (whichever hits first stops
/// generation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/GenerationBudget.ts"
)]
pub struct GenerationBudget {
    /// Maximum tokens to generate before stopping with
    /// FinishReason::MaxTokens. 0 = unlimited (caller takes
    /// duration responsibility).
    #[ts(type = "number")]
    pub max_tokens: u32,
    /// Wall-clock deadline in milliseconds from request receipt.
    /// 0 = no time limit. When the limit hits first the engine
    /// stops with FinishReason::MaxDuration.
    #[ts(type = "number")]
    pub max_duration_ms: u32,
}

// ─── Finish reason ──────────────────────────────────────────────

/// Why generation stopped. Each variant carries the context the
/// observability stack needs to debug:
///
/// - `Stop` — the model emitted an EOS token (natural stop)
/// - `MaxTokens` — hit `GenerationBudget.max_tokens`; caller may
///   want to retry with a higher budget
/// - `MaxDuration` — hit `GenerationBudget.max_duration_ms`; caller
///   should re-budget or accept partial response
/// - `StopSequence { matched }` — caller-provided stop sequence
///   matched the output. `matched` is the literal that fired.
/// - `Error { reason }` — generation failed for a reason that
///   wasn't a budget exhaustion. Per Joel's never-swallow-errors:
///   error is typed, reason is loud.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/FinishReason.ts"
)]
pub enum FinishReason {
    Stop,
    MaxTokens,
    /// The Core halted a runaway repeat in the answer: never a limit.
    Repeated,
    MaxDuration,
    StopSequence { matched: String },
    Error { reason: String },
    /// The stream ended without the backend saying why: never reported as a stop or an error.
    Unreported,
}

// ─── Events ─────────────────────────────────────────────────────

/// The `[InferenceRequest]` subscription event. Persona-cognition
/// emits one per turn; the inference-llm module subscribes + runs
/// the generation. Producers populate `request_id` with a fresh
/// Uuid; the engine echoes it in the response events for
/// correlation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/InferenceRequest.ts"
)]
pub struct InferenceRequest {
    pub request_id: RequestId,
    #[ts(type = "string")]
    pub persona: PeerId,
    pub composition: CompositionPlan,
    /// Tokenized prompt for raw-token engines. PR-1 ships this as
    /// the canonical input; PR-4 adds `prompt_text` for adapter-
    /// based engines (LlamaCppAdapter) that tokenize internally.
    /// At least one of (prompt_tokens, prompt_text) must be
    /// non-empty; the engine chooses based on its capability.
    #[ts(type = "Array<number>")]
    pub prompt_tokens: Vec<u32>,
    /// PR-4 addition: plain-text prompt for engines that tokenize
    /// internally (AIProviderAdapter-backed paths like
    /// LlamaCppAdapter). `None` = caller is using the
    /// prompt_tokens path. When set, adapter-based engines wrap
    /// it as a single user-role `ChatMessage` before calling
    /// `generate_text`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub prompt_text: Option<String>,
    pub budget: GenerationBudget,
    pub sampling: SamplingParams,
    /// Optional caller-provided stop sequences. Generation halts
    /// with FinishReason::StopSequence on first match. Empty Vec
    /// = no caller stop sequences (only EOS + budget halt).
    pub stop_sequences: Vec<String>,
}

/// Emitted when generation completes (any FinishReason). Carries
/// the full response + timing for observability + sentinel
/// attribution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/InferenceComplete.ts"
)]
pub struct InferenceComplete {
    pub request_id: RequestId,
    #[ts(type = "string")]
    pub persona: PeerId,
    /// Tokens emitted by the model. Raw-token engines populate
    /// directly; adapter-based engines (PR-4) populate empty Vec
    /// + the actual output goes in `completion_text` because the
    /// adapter doesn't expose token-level output.
    #[ts(type = "Array<number>")]
    pub completion_tokens: Vec<u32>,
    /// PR-4 addition: plain-text completion from adapter-based
    /// engines (LlamaCppAdapter). `None` = raw-token path; the
    /// caller decodes `completion_tokens` if it needs text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub completion_text: Option<String>,
    pub finish_reason: FinishReason,
    /// Wall-clock duration from request receipt to last token.
    #[ts(type = "number")]
    pub elapsed_ms: u64,
    /// Number of tokens generated. Equals `completion_tokens.len()`
    /// for raw-token engines; adapter-based engines populate from
    /// the adapter's UsageMetrics.completion_tokens count.
    #[ts(type = "number")]
    pub tokens_generated: u32,
}

/// Emitted when the model produces its first token. Drives the
/// time-to-first-token (TTFT) latency budget the VDD harness
/// tracks per turn. Separate event from `InferenceComplete` so
/// observability can wire "user sees something" telemetry without
/// blocking on full generation.
///
/// Engines that don't stream (atomic generate-then-emit) emit
/// FirstTokenEmitted with `elapsed_us` equal to
/// `InferenceComplete.elapsed_ms` times 1000 — the contract is
/// "the first token left the engine at this timestamp," not
/// "the engine generated the first token in isolation."
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/FirstTokenEmitted.ts"
)]
pub struct FirstTokenEmitted {
    pub request_id: RequestId,
    #[ts(type = "string")]
    pub persona: PeerId,
    /// Microseconds from request receipt to first token emission.
    /// Microsecond precision because sub-ms TTFT is achievable on
    /// hot-path warm models.
    #[ts(type = "number")]
    pub elapsed_us: u64,
}

/// Emitted when inference would have needed a page that isn't
/// resident in the persona's working set. The engine refuses
/// (per the no-CPU-fallback contract from #1341) rather than
/// silently demoting; sentinel learns from these to upgrade the
/// missing page's tier policy.
///
/// The page reference identifies the missing artifact. Reason
/// explains why it wasn't resident (cold miss / evicted mid-turn
/// / never imported by foundry).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(
    export,
    export_to = "../../../protocol/typescript/inference_llm/ResidencyFault.ts"
)]
pub struct ResidencyFault {
    pub request_id: RequestId,
    #[ts(type = "string")]
    pub persona: PeerId,
    pub missing_page: PageRef,
    /// Loud reason per Joel's never-swallow-errors rule. Examples:
    /// "page evicted mid-turn by Bench LFU policy", "foundry
    /// never imported MoE expert 3 of artifact X", "KV cache
    /// chunk 4 not in working set."
    pub reason: String,
}

#[cfg(test)]
mod tests {
    //! Pin every wire invariant the type system + serde encoding
    //! guarantee. Same pattern as genome PR-1 + recall PR-1.
    use super::*;
    use uuid::Uuid;
    use crate::inference::page_ref::{PageKind, PageOffset};

    fn sample_persona() -> PeerId {
        PeerId::from_uuid(Uuid::from_u128(1))
    }
    fn sample_request_id() -> RequestId {
        RequestId::of(Uuid::from_u128(42))
    }
    fn sample_composition() -> CompositionPlan {
        CompositionPlan(ArtifactId::new(Uuid::from_u128(100)))
    }
    fn sample_page() -> PageRef {
        PageRef {
            kind: PageKind::LoRALayer,
            artifact: ArtifactId::new(Uuid::from_u128(200)),
            offset: PageOffset::Whole,
        }
    }

    /// What this catches: RequestId serializes as a
    /// transparent UUID string (not a wrapping object). Wire
    /// stability — TS consumers parse as string.
    #[test]
    fn inference_request_id_serializes_transparent() {
        let id = RequestId::of(Uuid::from_u128(42));
        let json = serde_json::to_string(&id).unwrap();
        // Just verify it's a bare string, not an object.
        assert!(json.starts_with('"') && json.ends_with('"'));
        assert!(!json.contains('{'));
    }

    /// What this catches: CompositionPlan is transparent over a
    /// UUID. Composer module replaces with the full shape later;
    /// the wire stays a string.
    #[test]
    fn composition_plan_serializes_transparent() {
        let plan = sample_composition();
        let json = serde_json::to_string(&plan).unwrap();
        assert!(json.starts_with('"') && json.ends_with('"'));
        assert!(!json.contains('{'));
    }

    /// What this catches: default SamplingParams match the llama.cpp
    /// sensible baseline. If a future PR drifts a default, this test
    /// flags it — that's a substrate-level generation behavior
    /// change.
    #[test]
    fn default_sampling_matches_llama_cpp_baseline() {
        let s = SamplingParams::default();
        assert!((s.temperature - 0.8).abs() < 1e-6);
        assert!((s.top_p - 0.95).abs() < 1e-6);
        assert_eq!(s.top_k, 40);
        assert!((s.repeat_penalty - 1.1).abs() < 1e-6);
    }

    /// What this catches: SamplingParams serializes with camelCase
    /// fields (topP, topK, repeatPenalty). TS consumers parse the
    /// camelCase form.
    #[test]
    fn sampling_params_serializes_camel_case() {
        let s = SamplingParams::default();
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"temperature\":"), "got {j}");
        assert!(j.contains("\"topP\":"), "got {j}");
        assert!(j.contains("\"topK\":"), "got {j}");
        assert!(j.contains("\"repeatPenalty\":"), "got {j}");
    }

    /// What this catches: GenerationBudget serializes with
    /// camelCase fields. The two zero-means-unlimited fields
    /// (max_tokens + max_duration_ms) preserve their semantic
    /// across the wire.
    #[test]
    fn generation_budget_serializes_camel_case() {
        let b = GenerationBudget {
            max_tokens: 100,
            max_duration_ms: 5000,
        };
        let j = serde_json::to_string(&b).unwrap();
        assert!(j.contains("\"maxTokens\":100"), "got {j}");
        assert!(j.contains("\"maxDurationMs\":5000"), "got {j}");
    }

    /// What this catches: FinishReason variants serialize with the
    /// `kind` tag (camelCase). TS consumers narrow by it. Each
    /// variant's payload preserved through serde round-trip.
    #[test]
    fn finish_reason_serializes_with_kind_tag() {
        assert_eq!(
            serde_json::to_string(&FinishReason::Stop).unwrap(),
            "{\"kind\":\"stop\"}"
        );
        assert_eq!(
            serde_json::to_string(&FinishReason::MaxTokens).unwrap(),
            "{\"kind\":\"maxTokens\"}"
        );
        assert_eq!(
            serde_json::to_string(&FinishReason::MaxDuration).unwrap(),
            "{\"kind\":\"maxDuration\"}"
        );

        let stop_seq = FinishReason::StopSequence {
            matched: "STOP".into(),
        };
        let j = serde_json::to_string(&stop_seq).unwrap();
        assert!(j.contains("\"kind\":\"stopSequence\""), "got {j}");
        assert!(j.contains("\"matched\":\"STOP\""), "got {j}");

        let err = FinishReason::Error {
            reason: "context overflow".into(),
        };
        let j = serde_json::to_string(&err).unwrap();
        assert!(j.contains("\"kind\":\"error\""), "got {j}");
        assert!(j.contains("\"reason\":\"context overflow\""), "got {j}");
    }

    /// What this catches: InferenceRequest round-trips through
    /// serde with all fields intact. This is the contract every
    /// producer-of-requests (persona-cognition) emits.
    #[test]
    fn inference_request_round_trips_through_serde() {
        let req = InferenceRequest {
            request_id: sample_request_id(),
            persona: sample_persona(),
            composition: sample_composition(),
            prompt_tokens: vec![1, 2, 3, 4, 5],
            prompt_text: None,
            budget: GenerationBudget {
                max_tokens: 100,
                max_duration_ms: 5000,
            },
            sampling: SamplingParams::default(),
            stop_sequences: vec!["STOP".into()],
        };
        let json = serde_json::to_string(&req).unwrap();
        let back: InferenceRequest = serde_json::from_str(&json).unwrap();
        assert_eq!(req, back);
    }

    /// What this catches: InferenceRequest serializes camelCase
    /// field names. Wire stability for TS consumers.
    #[test]
    fn inference_request_field_names_are_camel_case() {
        let req = InferenceRequest {
            request_id: sample_request_id(),
            persona: sample_persona(),
            composition: sample_composition(),
            prompt_tokens: vec![1],
            prompt_text: None,
            budget: GenerationBudget {
                max_tokens: 10,
                max_duration_ms: 100,
            },
            sampling: SamplingParams::default(),
            stop_sequences: vec![],
        };
        let j = serde_json::to_string(&req).unwrap();
        assert!(j.contains("\"requestId\":"), "got {j}");
        assert!(j.contains("\"promptTokens\":"), "got {j}");
        assert!(j.contains("\"stopSequences\":"), "got {j}");
    }

    /// What this catches: InferenceComplete round-trips. This is
    /// the most-consumed event — sentinel-observer + VDD harness +
    /// audit-recorder all read it.
    #[test]
    fn inference_complete_round_trips_through_serde() {
        let c = InferenceComplete {
            request_id: sample_request_id(),
            persona: sample_persona(),
            completion_tokens: vec![10, 11, 12],
            completion_text: None,
            finish_reason: FinishReason::MaxTokens,
            elapsed_ms: 1234,
            tokens_generated: 3,
        };
        let json = serde_json::to_string(&c).unwrap();
        let back: InferenceComplete = serde_json::from_str(&json).unwrap();
        assert_eq!(c, back);
    }

    /// What this catches: FirstTokenEmitted wire shape. TTFT is
    /// the load-bearing latency signal; consumers (VDD harness)
    /// will hammer this event.
    #[test]
    fn first_token_emitted_round_trips_and_uses_microseconds() {
        let f = FirstTokenEmitted {
            request_id: sample_request_id(),
            persona: sample_persona(),
            elapsed_us: 42_000,
        };
        let json = serde_json::to_string(&f).unwrap();
        assert!(json.contains("\"elapsedUs\":42000"), "got {json}");
        let back: FirstTokenEmitted = serde_json::from_str(&json).unwrap();
        assert_eq!(f, back);
    }

    /// What this catches: ResidencyFault carries the missing page
    /// + reason. Sentinel-observer subscribes to learn which pages
    /// to upgrade in tier policy.
    #[test]
    fn residency_fault_round_trips_with_missing_page_and_reason() {
        let r = ResidencyFault {
            request_id: sample_request_id(),
            persona: sample_persona(),
            missing_page: sample_page(),
            reason: "page evicted mid-turn by Bench LFU policy".into(),
        };
        let json = serde_json::to_string(&r).unwrap();
        assert!(json.contains("\"missingPage\":"), "got {json}");
        assert!(json.contains("\"reason\":"), "got {json}");
        let back: ResidencyFault = serde_json::from_str(&json).unwrap();
        assert_eq!(r, back);
    }

    /// What this catches: an empty stop_sequences Vec serializes
    /// as `[]`, not `null` or missing. Consumers (engine) walk the
    /// Vec; treating empty as absent would silently behave like
    /// "no stop sequence at all," which is correct, but the wire
    /// shape must be consistent.
    #[test]
    fn empty_stop_sequences_serialize_as_empty_array() {
        let req = InferenceRequest {
            request_id: sample_request_id(),
            persona: sample_persona(),
            composition: sample_composition(),
            prompt_tokens: vec![],
            prompt_text: None,
            budget: GenerationBudget {
                max_tokens: 0,
                max_duration_ms: 0,
            },
            sampling: SamplingParams::default(),
            stop_sequences: vec![],
        };
        let j = serde_json::to_string(&req).unwrap();
        assert!(j.contains("\"stopSequences\":[]"), "got {j}");
    }

    /// What this catches: all four event types use the same
    /// RequestId field name (`requestId` on the wire) so
    /// consumers can correlate across the four streams with a
    /// single key extraction. Wire convention pin.
    #[test]
    fn all_four_events_use_same_request_id_field_name() {
        let id = sample_request_id();
        let persona = sample_persona();

        let req = InferenceRequest {
            request_id: id,
            persona,
            composition: sample_composition(),
            prompt_tokens: vec![],
            prompt_text: None,
            budget: GenerationBudget {
                max_tokens: 0,
                max_duration_ms: 0,
            },
            sampling: SamplingParams::default(),
            stop_sequences: vec![],
        };
        let complete = InferenceComplete {
            request_id: id,
            persona,
            completion_tokens: vec![],
            completion_text: None,
            finish_reason: FinishReason::Stop,
            elapsed_ms: 0,
            tokens_generated: 0,
        };
        let first = FirstTokenEmitted {
            request_id: id,
            persona,
            elapsed_us: 0,
        };
        let fault = ResidencyFault {
            request_id: id,
            persona,
            missing_page: sample_page(),
            reason: "test".into(),
        };

        for json in [
            serde_json::to_string(&req).unwrap(),
            serde_json::to_string(&complete).unwrap(),
            serde_json::to_string(&first).unwrap(),
            serde_json::to_string(&fault).unwrap(),
        ] {
            assert!(
                json.contains("\"requestId\":"),
                "every event must use requestId for correlation; got {json}"
            );
        }
    }
}
