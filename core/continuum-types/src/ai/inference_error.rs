//! Why a generation failed — as a TYPE, decided once at the adapter seam.
//!
//! # The defect this exists to kill
//!
//! Every inference failure used to reach cognition as a `String`
//! (`Err(format!("… returned 400 Bad Request: {body}"))`). A caller that needed
//! to know *what kind* of failure it was had exactly one option: match on the
//! prose. Nobody did — so `cognition::act_observe::settle` treated EVERY fault
//! as transient and retried it blind.
//!
//! That is correct for a wedged backend (measured under #386: the next
//! generation succeeds ~2/3 of the time). It is catastrophic for a context
//! overflow, which is *deterministic*: the same prompt against the same slot
//! returns the same 400 forever. Measured live on 2026-08-13 — four distinct
//! overflows on one lane, each overshooting by a small margin, each retried to
//! exhaustion, each burning a whole turn:
//!
//! ```text
//! request (15697 tokens) exceeds the available context size (15104 tokens)
//! request (16751 tokens) exceeds the available context size (16384 tokens)
//! ```
//!
//! The server told us the kind (`"type":"exceed_context_size"`) AND both
//! numbers. We `format!`-ed them into prose and threw the structure away, then
//! could not act on what we had been handed.
//!
//! # The rule
//!
//! Parse the backend's error body **once**, here, at the boundary where the
//! wire shape is still known. Downstream matches on a variant. No consumer of
//! this type ever calls `.contains()` on an error message — if you find
//! yourself wanting to, the missing thing is a variant, and it belongs in this
//! file ([[the-same-bug-at-two-sites-is-a-missing-constraint]]).

use std::fmt;

/// The memory tier a [`InferenceError::NoPlace`] found no room on: part of the error's type, so its readers need no
/// dependency of their own.
pub use continuum_blocks::TierKind;

/// A generation failure, classified at the adapter seam.
///
/// `Display` deliberately reproduces the operator-facing prose the untyped
/// `String` used to carry, so probes and receipts read identically after the
/// conversion — the type adds a decision surface without costing legibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InferenceError {
    /// The prompt did not fit the slot the backend actually has.
    ///
    /// PERMANENT for an unchanged prompt: retrying verbatim cannot succeed.
    /// The caller's correct move is to re-render within `available` (minus its
    /// own completion reserve) and try again, or surrender loud if it is
    /// already minimal. `available` is the backend's OWN number and therefore
    /// outranks any window figure cached from a serving plan.
    ContextExceeded { requested: u32, available: u32 },

    /// The backend is not reachable / not up. Retry may succeed once it is.
    Unavailable(String),

    /// A fault with no better classification — the #386 case. Retry is
    /// reasonable and bounded.
    Transient(String),

    /// The stream from `provider` closed before the server said it was done (neither a finish
    /// reason nor `[DONE]`): a stop or a crash cut the generation. Never a served answer; the
    /// identical request can succeed once the engine is back (card 55d69e9c).
    StreamCut { provider: String },

    /// The backend answered, but not in a shape we can use (bad JSON, missing
    /// field, unexpected schema). Retrying verbatim is unlikely to help; this
    /// is a bug on one side of the wire, so it must stay loud.
    Protocol(String),

    /// The request carried `tail_tools` (verbs callable outside her rendered head), but the
    /// engine it is routed to now does not take them: the lane was replaced, its build is not
    /// verified, or the route moved to another server. Sending it without the tail would hand
    /// her a head that lacks verbs she was told she could call, so it is refused instead.
    /// PERMANENT for the unchanged request: the caller rebuilds her surface without the tail.
    TailToolsUnreachable { model: String },

    /// The request was priced behind the engine's exact prompt count (its `admission` says
    /// `EngineCounted`), but the engine it reaches cannot count its prompt now (the route
    /// moved to a lane without the count). Sending it would admit a prompt priced below its
    /// estimate with no exact check, so it is refused before anything is sent. PERMANENT for
    /// the unchanged request: the caller re-prices at its estimate.
    AdmissionUncounted { model: String },

    /// Her grant changed between render and dispatch (a re-home while she waited for a lane):
    /// the request was priced against `rendered`, her grant is now `current` (`None` = withdrawn).
    /// Refused before anything is sent. PERMANENT for the unchanged request: the caller re-renders
    /// against the current grant.
    GrantChanged { rendered: u32, current: Option<u32> },

    /// The request carries a think budget the adapter (or the peer it reaches) cannot carry: no
    /// reasoning-budget sampler, or a grid peer that does not advertise one. Refused before
    /// anything is sent, never generated with an unbounded think. PERMANENT for this adapter.
    ThinkUnenforceable { model: String },

    /// The request asks for a JSON schema the adapter cannot enforce (no schema-to-grammar path,
    /// or a provider without structured output). Refused before anything is sent, never answered
    /// unconstrained for a parser that expects the shape. PERMANENT for this adapter.
    FormatUnenforceable { model: String },

    /// The request is a role's reading of a mind (`reads`), and the adapter it reached sends requests over a
    /// wire. `reads` never crosses one, so the request would arrive as the role's with no room and be captured
    /// there as open. Refused before the request is sent. PERMANENT for this adapter: a reading runs only on the
    /// engine in this process.
    ReadingUncarried,

    /// The turn carries camera views, and the lane resolved for it is not the engine in this process. Views are
    /// leases on this node's memory and never cross a wire, so the turn is refused before a frame is acquired,
    /// never sent without what she was to see. PERMANENT for this lane: her next act resolves her lane again.
    /// A DEFECT wherever it is reached: every lane a mind is served on has a way to see. It names the lane and the
    /// model so the first one is seen.
    SightUncarried { lane: String, model: String },

    /// The camera she was to see closed, or left her audience, before her turn had read its picture. No picture was
    /// shown and no word of hers was made. PERMANENT for the unchanged request: the caller sends the turn again
    /// without the view and says the camera closed. The closing costs her the picture, never the turn.
    ViewWithdrawn,

    /// The request followed a generation of hers (`after_generation`) her stream no longer ends with: a restart, a
    /// fold or another act moved it. Nothing was prefilled. PERMANENT for the unchanged request: the caller sends
    /// her whole prompt once.
    ContinuationLost(super::refusals::ContinuationLost),

    /// Her turn's sampler refused: the render's grammar or thinking tags could not become a sampler,
    /// or a step its grammar could not accept. PERMANENT for the same render: resending meets it again.
    Sampler(super::engine_cause::EngineCause),

    /// The node's board had no room for her prompt's forms (`bytes` on `tier`) when her turn was held as blocks:
    /// nothing was sent. The unchanged request succeeds once the board has room, so the caller parks on the
    /// board's next release, never resends into the same refusal (the 5090, 2026-12-14: 1,238 refusals read
    /// as deliberation faults while the drive was full).
    /// `consumer` is the board consumer that was refused, so the wait reads room where the refusal was.
    NoPlace { bytes: usize, tier: TierKind, consumer: &'static str },

    /// A gene the request wears would not load against the served model (its file is missing, or was made
    /// for another base): permanent for the unchanged request, so it is refused, never resent (the M5,
    /// 2026-12-16: qwen35moe genes asked of a Qwen4 engine).
    GeneUnloadable(GeneRefusal),

    /// The caller's `tool_choice` demanded a call (required, or a named function) and the turn ended without
    /// the one it asked for. Never answered as a finished turn and never repaired by writing a call for her.
    /// PERMANENT for the unchanged request when its token limit cut it; said to the caller either way.
    CallOwed(super::refusals::CallOwed),
}

/// Why a gene a request wears cannot be loaded as asked: permanent until the request names another file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GeneRefusal {
    /// The served model's loader refused the file.
    Load(super::engine_cause::EngineCause),
    /// Its file could not be read.
    Unread { path: String, kind: std::io::ErrorKind },
}

impl std::fmt::Display for GeneRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(refused) => write!(f, "{refused}"),
            Self::Unread { path, kind } => write!(f, "the gene file {path} could not be read: {kind}"),
        }
    }
}

impl InferenceError {
    /// Which failure this is, for a receipt: never its text, which can hold what a mind wrote.
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ContextExceeded { .. } => "context_exceeded",
            Self::Unavailable(_) => "unavailable",
            Self::Transient(_) => "transient",
            Self::StreamCut { .. } => "stream_cut",
            Self::Protocol(_) => "protocol",
            Self::TailToolsUnreachable { .. } => "tail_tools_unreachable",
            Self::AdmissionUncounted { .. } => "admission_uncounted",
            Self::GrantChanged { .. } => "grant_changed",
            Self::ThinkUnenforceable { .. } => "think_unenforceable",
            Self::FormatUnenforceable { .. } => "format_unenforceable",
            Self::ReadingUncarried => "reading_uncarried",
            Self::SightUncarried { .. } => "sight_uncarried",
            Self::ViewWithdrawn => "view_withdrawn",
            Self::ContinuationLost(_) => "continuation_lost",
            Self::Sampler(_) => "sampler",
            Self::NoPlace { .. } => "no_place",
            Self::GeneUnloadable(_) => "gene_unloadable",
            Self::CallOwed(_) => "call_owed",
        }
    }

    /// Is retrying the IDENTICAL request capable of succeeding?
    ///
    /// This is the predicate the settle loop needs and could not previously
    /// express. `ContextExceeded` answers `false` — which is the whole point:
    /// it must be re-rendered, not resent.
    pub fn is_retryable_unchanged(&self) -> bool {
        match self {
            Self::ContextExceeded { .. } => false,
            Self::Protocol(_) => false,
            Self::TailToolsUnreachable { .. } => false,
            Self::AdmissionUncounted { .. } => false,
            Self::GrantChanged { .. } => false,
            Self::ThinkUnenforceable { .. } => false,
            Self::FormatUnenforceable { .. } => false,
            Self::ReadingUncarried => false,
            Self::SightUncarried { .. } | Self::ViewWithdrawn => false,
            Self::Sampler(_) => false,
            Self::ContinuationLost(_) => false,
            Self::NoPlace { .. } => false, // succeeds only once the board has room: parked, never resent
            Self::GeneUnloadable(_) => false,
            Self::CallOwed(_) => false,
            Self::Unavailable(_) | Self::Transient(_) | Self::StreamCut { .. } => true,
        }
    }

    /// Classify an HTTP error response from an OpenAI-compatible backend.
    ///
    /// `body` is the raw response body. llama-server sends
    /// `{"error":{"code":400,"message":"…","type":"exceed_context_size"}}`;
    /// Current structured errors carry `n_prompt_tokens` and `n_ctx`. Their
    /// values are authoritative even when the diagnostic prose disagrees.
    /// An untagged response is never decoded from its prose: it stays unclassified.
    /// Cost note: an overflow is only ever a 400, so the JSON parse is gated on
    /// that status — every other failure classifies without touching the body.
    /// Nothing here runs on the success path.
    pub fn from_http(status: u16, body: &str) -> Self {
        if status == 400 {
            if let Some(parsed) = Self::parse_context_exceeded(body) {
                return parsed;
            }
        }
        if status == 503 || status == 502 || status == 504 {
            return Self::Unavailable(format!("backend returned {status}: {body}"));
        }
        Self::Transient(format!("backend returned {status}: {body}"))
    }

    /// Extract `ContextExceeded` from an error body, or `None` if it is not one.
    fn parse_context_exceeded(body: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(body).ok()?;
        let error = value.get("error")?;
        if let Some(tag) = error.get("type") {
            if !matches!(
                tag.as_str(),
                Some("exceed_context_size" | "exceed_context_size_error")
            ) {
                return None;
            }
            let count = |field: &str| {
                error
                    .get(field)?
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| *n > 0)
            };
            return Some(match (count("n_prompt_tokens"), count("n_ctx")) {
                (Some(requested), Some(available)) => Self::ContextExceeded {
                    requested,
                    available,
                },
                _ => Self::Protocol(
                    "tagged context overflow lacks valid positive n_prompt_tokens/n_ctx".into(),
                ),
            });
        }
        // An untagged body carries no authority (our fork tags every overflow with its counts):
        // never decoded from its prose, so it stays the unclassified fault it is.
        None
    }
}

impl fmt::Display for InferenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ContextExceeded {
                requested,
                available,
            } => write!(
                f,
                "request ({requested} tokens) exceeds the slot's available context size ({available} tokens)"
            ),
            Self::Unavailable(detail) => write!(f, "backend unavailable: {detail}"),
            Self::Transient(detail) => write!(f, "{detail}"),
            Self::StreamCut { provider } => write!(
                f,
                "{provider}: the stream closed with neither a finish reason nor [DONE]: the generation was interrupted, not finished"
            ),
            Self::Protocol(detail) => write!(f, "protocol error: {detail}"),
            Self::TailToolsUnreachable { model } => write!(
                f,
                "the engine serving {model} does not take tail_tools now: rebuild the request without its tail"
            ),
            Self::AdmissionUncounted { model } => write!(
                f,
                "the engine serving {model} cannot count this prompt exactly now: re-price it at its estimate"
            ),
            Self::GrantChanged { rendered, current } => write!(
                f,
                "her grant changed since this request was rendered ({rendered} -> {current:?}): re-render it"
            ),
            Self::ThinkUnenforceable { model } => write!(
                f,
                "the adapter serving {model} cannot bound this turn's think: refused rather than sent unbounded"
            ),
            Self::ReadingUncarried => {
                f.write_str("this adapter sends requests over a wire, and a role's reading of a mind never leaves this process")
            }
            Self::SightUncarried { lane, model } => write!(
                f,
                "this turn carries camera views, and its lane ({lane}, serving {model}) has no way to see: a defect of that lane, never sent without the views"
            ),
            Self::ViewWithdrawn => f.write_str("the camera closed before this turn had read its picture"),
            Self::FormatUnenforceable { model } => write!(
                f,
                "the adapter serving {model} cannot enforce this request's JSON schema: refused rather than answered unconstrained"
            ),
            Self::Sampler(refused) => write!(f, "her sampler refused: {refused}"),
            Self::GeneUnloadable(refused) => write!(f, "a gene she wears would not load: {refused}"),
            Self::CallOwed(owed) => write!(f, "{owed}"),
            Self::ContinuationLost(lost) => write!(f, "the generation this request follows is not her stream's end: {lost}"),
            Self::NoPlace { bytes, tier, consumer } => write!(f, "the board has no room for {bytes} bytes of {consumer} on {tier:?}"),
        }
    }
}

impl std::error::Error for InferenceError {}

impl From<super::refusals::CallOwed> for InferenceError {
    fn from(owed: super::refusals::CallOwed) -> Self {
        Self::CallOwed(owed)
    }
}

/// Adopting an untyped error is always possible and always honest: an
/// unclassified failure IS `Transient` under the #386 policy. This keeps the
/// conversion one-directional — call sites migrate to real variants over time,
/// and none of them regress into string matching in the meantime.
impl From<String> for InferenceError {
    fn from(message: String) -> Self {
        Self::Transient(message)
    }
}

impl From<&str> for InferenceError {
    fn from(message: &str) -> Self {
        Self::Transient(message.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the live 2026-08-13 defect — a tagged llama-server
    // context overflow must classify as ContextExceeded carrying BOTH numbers,
    // so the settle loop can re-render instead of resending forever.
    #[test]
    fn tagged_llama_server_overflow_classifies_with_both_numbers() {
        let body = r#"{"error":{"code":400,"message":"diagnostic text is not the authority: 1, 2","type":"exceed_context_size_error","n_prompt_tokens":29722,"n_ctx":29440}}"#;
        assert_eq!(
            InferenceError::from_http(400, body),
            InferenceError::ContextExceeded {
                requested: 29722,
                available: 29440
            }
        );
    }

    // what this catches: aa5888a9 — malformed structured evidence must not
    // obtain plausible capacity from the message, nor from another error tag.
    #[test]
    fn tagged_overflow_never_recovers_counts_from_diagnostic_prose() {
        for counts in [
            "",
            r#","n_prompt_tokens":"29722","n_ctx":29440"#,
            r#","n_prompt_tokens":29722,"n_ctx":0"#,
            r#","n_prompt_tokens":4294967296,"n_ctx":29440"#,
        ] {
            let body = format!(
                r#"{{"error":{{"type":"exceed_context_size_error","message":"request (29722 tokens) exceeds the available context size (29440 tokens)"{counts}}}}}"#
            );
            assert!(matches!(
                InferenceError::from_http(400, &body),
                InferenceError::Protocol(_)
            ));
        }
        let foreign = r#"{"error":{"type":"invalid_request_error","message":"request (29722 tokens) exceeds the available context size (29440 tokens)","n_prompt_tokens":29722,"n_ctx":29440}}"#;
        assert!(matches!(
            InferenceError::from_http(400, foreign),
            InferenceError::Transient(_)
        ));
    }

    // what this catches: the reason this type exists at all — a context
    // overflow must NOT be treated as retryable-unchanged, because the same
    // prompt against the same slot 400s forever (it burned whole turns).
    #[test]
    fn context_exceeded_is_not_retryable_unchanged() {
        let err = InferenceError::ContextExceeded {
            requested: 16751,
            available: 16384,
        };
        assert!(!err.is_retryable_unchanged());
        // …while the #386 transient fault, which measurably recovers, still is.
        assert!(InferenceError::Transient("decode stalled".into()).is_retryable_unchanged());
    }

    // what this catches: an overflow decided from prose. Our fork tags every overflow with its
    // counts (`exceed_context_size`, `n_prompt_tokens`, `n_ctx`); an untagged body's wording is
    // never matched, so it stays an unclassified fault rather than a guessed count.
    #[test]
    fn an_untagged_overflow_is_never_read_from_its_prose() {
        let body = r#"{"error":{"code":400,"message":"request (15697 tokens) exceeds the available context size (15104 tokens)"}}"#;
        assert!(matches!(InferenceError::from_http(400, body), InferenceError::Transient(_)));
    }

    // what this catches: over-eager classification. A 400 that is NOT a context
    // problem must stay Transient — misreading one as ContextExceeded would
    // shrink a prompt for no reason and hide the real fault.
    #[test]
    fn unrelated_400_does_not_become_context_exceeded() {
        let body = r#"{"error":{"code":400,"message":"invalid 'temperature': expected number","type":"invalid_request_error"}}"#;
        assert!(matches!(
            InferenceError::from_http(400, body),
            InferenceError::Transient(_)
        ));
    }

    // what this catches: a 503 is a distinct condition from a generic fault —
    // both retry, but conflating them would lose the "backend is down" signal
    // an operator needs on the receipt.
    #[test]
    fn service_unavailable_classifies_as_unavailable() {
        assert!(matches!(
            InferenceError::from_http(503, "upstream not ready"),
            InferenceError::Unavailable(_)
        ));
    }

    // what this catches: Display must preserve the operator-facing prose so
    // probes/receipts stay legible after the String→type migration.
    #[test]
    fn display_keeps_the_numbers_an_operator_needs() {
        let shown = InferenceError::ContextExceeded {
            requested: 16751,
            available: 16384,
        }
        .to_string();
        assert!(shown.contains("16751"), "requested must survive: {shown}");
        assert!(shown.contains("16384"), "available must survive: {shown}");
    }

    // what this catches: a non-JSON body (proxy HTML, empty) must not panic and
    // must degrade to Transient rather than being dropped.
    #[test]
    fn non_json_body_degrades_to_transient_without_panicking() {
        assert!(matches!(
            InferenceError::from_http(400, "<html>502 Bad Gateway</html>"),
            InferenceError::Transient(_)
        ));
    }
}
