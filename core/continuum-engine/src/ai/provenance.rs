//! What a turn's generations ACTUALLY did — the receipts credit is traced through.
//!
//! Card 0d51573a. A cycle makes MULTIPLE generation calls, and there is no canonical
//! singular request among them, so a turn's provenance is an ORDERED COLLECTION of
//! receipts rather than one id. `TurnMetrics` aggregates across a cycle and is
//! therefore not a single-request owner; it cannot answer "which call produced this".
//!
//! ## A fault is a RECEIPT, not a missing one
//!
//! The tempting shape is `Option<GenerationReceipt>` — present on success, absent on
//! failure. That is wrong here and the reason is measured: `LlmDeliberationFaculty`
//! accepts `Ok(TextGenerationResponse)` even when `finish_reason` is
//! [`crate::ai::types::FinishReason::Error`], so partial failed text can become a decision (Astra,
//! 2026-09-08). **If a fault were modelled as an absence, a generation that failed and
//! a generation that never happened would be the same value** — and the turn's record
//! would then claim cleaner provenance than the turn actually had. Every dispatched
//! call leaves a receipt; the receipt says which way it went.
//!
//! ## Two ids, and only one of them is the key
//!
//! [`GenerationReceipt::submitted_request_id`] is `TextGenerationRequest::request_id`
//! as SUBMITTED — assigned once at dispatch and shared with the Mind capture's
//! `CycleId`, which is what makes playback and credit join on the same value. Some
//! adapters mint their own id and return it; that one lives in
//! [`Served::provider_request_id`] and **never replaces the submitted key**. Swapping
//! them hands playback an id the capture never saw, and it breaks precisely on a lane
//! substitution — the case the whole card exists for.

// `FinishReason` is deliberately NOT imported here: classification goes through
// `TextGenerationResponse::generation_error()` (#3917), the single shared
// definition of "did this call fail". Matching on the enum directly would grow a
// second, divergent rule.
use crate::ai::types::TextGenerationResponse;

/// ONE dispatched generation, and what became of it. `PartialEq` only: the gene scales are f64.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GenerationReceipt {
    /// **THE JOIN KEY.** `TextGenerationRequest::request_id` as submitted, assigned
    /// once at `LlmDeliberationFaculty` dispatch. Never overwritten by anything an
    /// adapter returns.
    pub submitted_request_id: String,
    /// Which way this call went.
    pub outcome: GenerationOutcome,
    /// The prompt capture's cursor for this call, when a capture sink recorded it:
    /// the link from a training example back to the exact request she was served and
    /// the exact response she gave (card ad107e18, Kimi's provenance rule). `None`
    /// when no capture was installed; rows written before this field read as `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<String>,
    /// The genes this call ran with (each adapter's path, at a non-zero scale), in the
    /// order they were requested; empty = the base model alone. A gene is judged in her own
    /// work, not in a separate harness: the outcome the room gives this turn is attributed
    /// to exactly these genes (the promotion gate reads it). Rows written before this field
    /// read as empty, which is what those calls ran (no live page-in existed).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub genes: Vec<String>,
    /// The scale each of `genes` ran at, aligned with it: with `genes`, the phenotype the call
    /// ran (`genome::composer`), so an examiner can replay it with one gene off. Rows written
    /// before this field read as empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gene_scales: Vec<f64>,
    /// The one allocation her prompt was fitted under (FOCUS-CONTRACT rule 8): with `capture`,
    /// a lived call names the attention decision that shaped what she saw, so an outcome can be
    /// attributed to it and the call replayed under another policy. `None` for calls no view
    /// allocated, and for rows written before this field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation: Option<AllocationReceipt>,
}

/// The allocation a call's prompt was fitted under: the window it ran over, the build that
/// allocated it, and each claim's floor, want and grant, in tokens of that allocation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AllocationReceipt {
    pub window: u32,
    /// The build that ran the allocator: its policy revision until the policy has its own.
    pub revision: String,
    pub claims: Vec<ClaimGrant>,
    /// An act's output room as its request carried it (`None` for a pass, and for rows written
    /// before this field): the cap beside the model, the measured need and the density it was
    /// priced at, so a cut is read against the numbers that decided it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_room: Option<OutputRoom>,
}

/// How a prompt's price is admitted (its one owner is the request type).
pub use crate::ai::types::PromptAdmission;

/// One act's output room, as sent: what she was allowed to write and every input that decided it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputRoom {
    /// The model the request named.
    pub model: String,
    /// `max_tokens`: think plus answer, one claim.
    pub cap: u32,
    /// The think's bound inside the cap; `None` = the purpose's share rule.
    pub reasoning_budget: Option<u32>,
    /// Her measured output need (reasoning + answer, raised by a recent cut); `None` = unmeasured.
    pub need: Option<u32>,
    /// The calibration identity: the one observation the prompt was priced from, estimated
    /// tokens against the engine's count (1/1 = no observation).
    pub density_estimated: u64,
    pub density_measured: u32,
    pub admission: PromptAdmission,
}

/// One claim of an allocation: what it could not go below, what it wanted whole, and what it got.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimGrant {
    pub source: String,
    pub priority: u8,
    pub floor: u32,
    pub want: u32,
    pub grant: u32,
}

/// The genes a request actually runs with, and their scales: every requested adapter at a
/// non-zero scale. A zero-scale entry reaches no graph (the engine drops it), so it is not a
/// gene this turn ran on.
pub fn genes_of(adapters: Option<&[crate::ai::types::ActiveAdapterRequest]>) -> Vec<(String, f64)> {
    adapters
        .into_iter()
        .flatten()
        .filter(|a| a.scale != 0.0)
        .map(|a| {
            (
                if a.path.is_empty() {
                    a.name.clone()
                } else {
                    a.path.clone()
                },
                a.scale,
            )
        })
        .collect()
}

/// Served or faulted — both are outcomes, neither is an absence.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum GenerationOutcome {
    /// The call returned usable output.
    Served {
        /// What ANSWERED — `TextGenerationResponse::model`, not the configured
        /// `ctx.profile.model_id`. A fallback or lane substitution files the example
        /// under a base that never generated it if this is taken from config.
        model: String,
        /// Which adapter served it.
        provider: String,
        /// The provider's own id, when it returned one that differs from the
        /// submitted key. Recorded SEPARATELY and never in place of it.
        provider_request_id: Option<String>,
    },
    /// The call FAULTED. First-class, so a failure is distinguishable from a call
    /// that was never made.
    Faulted {
        /// What went wrong, in the adapter's own words where it gave any.
        detail: String,
        /// Who faulted, when known. A fault can still name its lane, and a fault
        /// whose lane is unknown is a different fact from one that named itself.
        model: Option<String>,
        provider: Option<String>,
    },
}

impl GenerationReceipt {
    /// Build a receipt from a response, classifying on the adapter's own verdict.
    ///
    /// `FinishReason::Error` means the adapter is telling us the call failed even
    /// though it handed back an `Ok`. Taking it at its word here is what stops
    /// partial failed text being recorded as a served generation.
    pub fn from_response(
        submitted_request_id: impl Into<String>,
        response: &TextGenerationResponse,
    ) -> Self {
        let submitted_request_id = submitted_request_id.into();
        // THE SHARED CLASSIFIER, not a local rule (#3917, canary 261b25fc). It covers
        // BOTH signals — `error` populated, or a bare `finish_reason=Error` — and it
        // is deliberately the ONLY definition of "did this call fail" in the tree.
        // An inline copy here would drift from the faculty that gates on the same
        // question, and the two disagreeing is exactly how a fault gets recorded as a
        // decision (Astra, 2026-09-08).
        let outcome = if let Some(detail) = response.generation_error() {
            GenerationOutcome::Faulted {
                detail: detail.to_string(),
                model: Some(response.model.clone()),
                provider: Some(response.provider.clone()),
            }
        } else {
            GenerationOutcome::Served {
                model: response.model.clone(),
                provider: response.provider.clone(),
                // Only worth recording when it actually differs; equal ids would be
                // the same fact stored twice.
                provider_request_id: (response.request_id != submitted_request_id)
                    .then(|| response.request_id.clone()),
            }
        };
        Self {
            submitted_request_id,
            outcome,
            capture: None,
            genes: Vec::new(),
            gene_scales: Vec::new(),
            allocation: None,
        }
    }

    /// Attach the genes the call ran with and their scales ([`genes_of`]).
    pub fn with_genes(mut self, genes: Vec<(String, f64)>) -> Self {
        (self.genes, self.gene_scales) = genes.into_iter().unzip();
        self
    }

    /// Attach the allocation the call's prompt was fitted under ([`AllocationReceipt`]).
    pub fn with_allocation(mut self, allocation: Option<AllocationReceipt>) -> Self {
        self.allocation = allocation;
        self
    }

    /// Attach the capture cursor the call was recorded under.
    pub fn with_capture(mut self, cursor: Option<&str>) -> Self {
        self.capture = cursor.filter(|c| !c.is_empty()).map(str::to_owned);
        self
    }

    /// Build a receipt for a call that failed before any response existed — a
    /// transport error, a refusal, a timeout.
    pub fn faulted(submitted_request_id: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            submitted_request_id: submitted_request_id.into(),
            outcome: GenerationOutcome::Faulted {
                detail: detail.into(),
                model: None,
                provider: None,
            },
            capture: None,
            genes: Vec::new(),
            gene_scales: Vec::new(),
            allocation: None,
        }
    }

    // NO `served()` / `served_model()` ACCESSORS. They existed here, read well, and
    // had ZERO production callers — the only call sites were the tests in this file,
    // which is a test asserting against a convenience it also justifies. Their doc
    // comments pointed at call sites that do not exist and at the `served` column
    // `stage_credit` fills in later, which is a FUTURE justification. Consumers match
    // on `outcome` directly; when a real reader needs a named accessor it arrives
    // with that reader, not ahead of it.
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::types::{FinishReason, TextGenerationResponse, UsageMetrics};

    fn response(finish: FinishReason, request_id: &str) -> TextGenerationResponse {
        TextGenerationResponse {
            text: "partial output before the adapter gave up".to_string(),
            finish_reason: finish,
            model: "qwen3.8-27b".to_string(),
            provider: "local".to_string(),
            usage: UsageMetrics::default(),
            response_time_ms: 12,
            request_id: request_id.to_string(),
            content: None,
            tool_calls: None,
            reasoning: None,
            routing: None,
            error: None,
            timing: None,
        }
    }

    fn errored_via_field(request_id: &str, message: &str) -> TextGenerationResponse {
        let mut r = response(FinishReason::Stop, request_id);
        r.error = Some(message.to_string());
        r
    }

    // what this catches: a FAULT recorded as a served generation. LlmDeliberationFaculty
    // accepts Ok(TextGenerationResponse) even when finish_reason=Error, so partial failed
    // text can become a decision (Astra, measured 2026-09-08). If `from_response` ignored
    // finish_reason, that failed call would enter a citizen's provenance as a normal
    // generation — and the turn's record would claim cleaner provenance than the turn had.
    // The fault must be a RECEIPT, not an absence, or a failed call and a call that never
    // happened become the same value.
    #[test]
    fn a_finish_reason_error_is_a_fault_receipt_not_a_served_generation() {
        let errored = GenerationReceipt::from_response(
            "req-submitted",
            &response(FinishReason::Error, "req-submitted"),
        );
        // Matched on `outcome` directly. This used to assert through `served()` /
        // `served_model()`, which had no production readers — the `Served` arm below
        // IS the "must not be recorded as served" assertion, and it fails just as
        // loudly without a public accessor kept alive to phrase it.
        match &errored.outcome {
            GenerationOutcome::Faulted {
                model, provider, ..
            } => {
                assert_eq!(
                    model.as_deref(),
                    Some("qwen3.8-27b"),
                    "a fault still names its lane when known"
                );
                assert_eq!(provider.as_deref(), Some("local"));
            }
            GenerationOutcome::Served { .. } => panic!(
                "finish_reason=Error classified as Served — text came back, but a failed \
                 call must not enter provenance as a normal generation"
            ),
        }

        // THE SECOND FAULT SIGNAL: an adapter can report failure by populating
        // `error` while finish_reason still reads Stop. Astra named both conditions;
        // implementing only finish_reason would leave this one recorded as served.
        let via_field = GenerationReceipt::from_response(
            "req-submitted",
            &errored_via_field("req-submitted", "upstream refused: context length exceeded"),
        );
        match &via_field.outcome {
            GenerationOutcome::Faulted { detail, .. } => assert_eq!(
                detail, "upstream refused: context length exceeded",
                "the adapter's own words are kept, not replaced by a generic description"
            ),
            GenerationOutcome::Served { .. } => {
                panic!("error=Some classified as Served, even though finish_reason read Stop")
            }
        }

        // POSITIVE CONTROL: an ordinary Stop MUST be served. Without this the assertions
        // above would pass identically if `from_response` faulted everything.
        let ok = GenerationReceipt::from_response(
            "req-submitted",
            &response(FinishReason::Stop, "req-submitted"),
        );
        match &ok.outcome {
            GenerationOutcome::Served { model, .. } => assert_eq!(
                model, "qwen3.8-27b",
                "the served model is what ANSWERED, taken from the response"
            ),
            GenerationOutcome::Faulted { .. } => {
                panic!("an ordinary completion must be a served generation")
            }
        }
    }

    // what this catches: the provider's id replacing the submitted one. The submitted id
    // is the join key shared with the Mind capture's CycleId; if an adapter that mints its
    // own id overwrote it, playback would be handed a key the capture never saw — and it
    // would break precisely on a lane substitution, the case this card exists for.
    #[test]
    fn a_provider_id_is_recorded_beside_the_submitted_key_never_in_place_of_it() {
        let differing = GenerationReceipt::from_response(
            "req-submitted",
            &response(FinishReason::Stop, "provider-minted-99"),
        );
        assert_eq!(
            differing.submitted_request_id, "req-submitted",
            "the submitted key survives an adapter that minted its own id"
        );
        match &differing.outcome {
            GenerationOutcome::Served {
                provider_request_id,
                ..
            } => assert_eq!(
                provider_request_id.as_deref(),
                Some("provider-minted-99"),
                "a differing provider id is kept, separately"
            ),
            GenerationOutcome::Faulted { .. } => panic!("Stop should be served"),
        }

        // And when they agree, the same fact is not stored twice.
        let same = GenerationReceipt::from_response(
            "req-submitted",
            &response(FinishReason::Stop, "req-submitted"),
        );
        match &same.outcome {
            GenerationOutcome::Served {
                provider_request_id,
                ..
            } => assert!(
                provider_request_id.is_none(),
                "an identical provider id is not worth recording twice"
            ),
            GenerationOutcome::Faulted { .. } => panic!("Stop should be served"),
        }
    }

    // what this catches: a turn's outcome credited to genes it did not run on. A gene is
    // judged in her own work, so the receipt must name exactly the genes that reached the
    // graph: a zero-scale entry reached none, and a receipt written before this field (no
    // live page-in existed) reads as the base model, not as unknown.
    #[test]
    fn a_receipt_names_the_genes_that_actually_ran() {
        use crate::ai::types::ActiveAdapterRequest;
        let gene = |name: &str, path: &str, scale: f64| ActiveAdapterRequest {
            name: name.into(),
            path: path.into(),
            domain: String::new(),
            scale,
        };
        let asked = [
            gene("kimi-dream-1", "/genes/kimi-1.gguf", 1.0),
            gene("off", "/genes/off.gguf", 0.0),
            gene("named", "", 0.5),
        ];
        assert_eq!(
            genes_of(Some(&asked)),
            vec![
                ("/genes/kimi-1.gguf".to_string(), 1.0),
                ("named".to_string(), 0.5)
            ]
        );
        assert!(genes_of(None).is_empty(), "no genome = the base model");
        let old: GenerationReceipt = serde_json::from_value(serde_json::json!({
            "submittedRequestId": "r", "outcome": {"kind": "faulted", "detail": "x"}
        }))
        .unwrap();
        assert!(old.genes.is_empty());
        let now = GenerationReceipt::faulted("r", "x")
            .with_genes(vec![("/genes/kimi-1.gguf".into(), 0.4)]);
        let round: GenerationReceipt =
            serde_json::from_value(serde_json::to_value(&now).unwrap()).unwrap();
        assert_eq!(round.genes, vec!["/genes/kimi-1.gguf".to_string()]);
        assert_eq!(
            round.gene_scales,
            vec![0.4],
            "the receipt carries the phenotype, scales included"
        );
    }
}
