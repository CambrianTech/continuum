//! VISION ADMISSION (card ea0cc485): a request for the vision sidecar's model is counted by the
//! fork's own template and tokenizer before any server sees it (its finished wire body, rendered
//! as llama-server renders it), its need (the counted prompt plus its own `max_tokens`) is
//! recorded with the demand owner (`vision_demand`), and it waits for the sidecar to serve a
//! window that holds it, bounded by the request's own wait bound.
//!
//! Counting opens the text model (no weights) and binds the projector for counting: blocking
//! native work, so it runs off the async runtime, once per vision model, and is reused.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::{Arc, LazyLock};

use serde_json::Value;

use crate::inference::vision_demand::VisionNeed;
use crate::inference::vision_wire::{marked_chat, MarkedChat};

#[derive(Debug, thiserror::Error)]
pub enum AdmissionRefused {
    #[error("the request for vision model {model} names no max_tokens: its answer budget is undeclared, so its need cannot be measured")]
    NoAnswerBudget { model: String },
    #[error("vision model {model} is not in the model registry")]
    UnknownModel { model: String },
    #[error("vision model {model} has no local GGUF to count with")]
    NoGguf { model: String },
    #[error("vision model {model} has no projector on disk to count with")]
    NoProjector { model: String },
    #[error(transparent)]
    Wire(#[from] crate::inference::vision_wire::WireRefused),
    #[error(transparent)]
    Count(#[from] llama::MediaCountRefused),
    #[error(transparent)]
    Quote(#[from] llama::MmprojQuoteRefused),
    #[error("the counting task did not finish: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("the request needs {tokens} tokens, more than a window can hold")]
    TooLarge { tokens: u64 },
    #[error("vision model {model} was not served at a window of {need} tokens within {waited:?}")]
    NotServed { model: String, need: NonZeroU32, waited: std::time::Duration },
}

impl AdmissionRefused {
    /// Can the identical request succeed later? Only a sidecar that has not come up yet; every
    /// other refusal is a fact about the request or the node's artifacts.
    pub fn is_retryable_unchanged(&self) -> bool {
        matches!(self, Self::NotServed { .. })
    }
}

/// A refusal as an [`InferenceError`](crate::ai::inference_error::InferenceError) carries it:
/// shared, and equal only to itself (its sources are errors, not values).
#[derive(Debug, Clone)]
pub struct SharedRefusal(pub Arc<AdmissionRefused>);

impl PartialEq for SharedRefusal {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for SharedRefusal {}

impl std::fmt::Display for SharedRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// One vision model's counter and the projector facts its need is sized from, opened once.
struct VisionTokenizer {
    counter: llama::MediaCounter,
    /// The image's tokens attend both ways: one image decodes in one micro-batch.
    non_causal: bool,
}

static TOKENIZERS: LazyLock<parking_lot::Mutex<BTreeMap<String, Arc<VisionTokenizer>>>> =
    LazyLock::new(Default::default);

/// `model`'s tokenizer, opened on first use and kept. Blocking: call off the runtime.
fn tokenizer_for(model: &str) -> Result<Arc<VisionTokenizer>, AdmissionRefused> {
    // Held across the open: two first requests for one model open it once.
    let mut tokenizers = TOKENIZERS.lock();
    if let Some(found) = tokenizers.get(model) {
        return Ok(found.clone());
    }
    let unknown = || AdmissionRefused::UnknownModel { model: model.to_string() };
    let registry = crate::model_registry::try_global().ok_or_else(unknown)?;
    let row = registry.model(model).ok_or_else(unknown)?;
    let gguf = crate::model_registry::artifacts::resolve_gguf_for_model(row)
        .ok_or_else(|| AdmissionRefused::NoGguf { model: model.to_string() })?;
    let mmproj = crate::model_registry::artifacts::resolve_mmproj_for_model(row)
        .ok_or_else(|| AdmissionRefused::NoProjector { model: model.to_string() })?;
    // The sidecar runs on the CPU (`LanePlacement::Cpu`): its projector's facts are priced there.
    let quote = llama::quote_mmproj(&mmproj, false)?;
    let opened = Arc::new(VisionTokenizer { counter: llama::MediaCounter::open(&gguf, &mmproj)?, non_causal: quote.non_causal });
    Ok(Arc::clone(tokenizers.entry(model.to_string()).or_insert(opened)))
}

/// THE count of a vision request's prompt tokens: every admission goes through this one function.
/// The request rendered through the model's own chat template, as llama-server renders it, then
/// counted with its images at their markers (`MediaCounter::count_chat`).
pub fn request_tokens(counter: &llama::MediaCounter, chat: &MarkedChat) -> Result<u64, AdmissionRefused> {
    Ok(counter.count_chat(&chat.request, &chat.images)?)
}

/// The most tokens any one of `images` becomes alone: its count with one marker less the count
/// of nothing (the text's own special tokens).
fn largest_image_tokens(counter: &llama::MediaCounter, images: &[llama::ImageSize]) -> Result<u64, AdmissionRefused> {
    let bare = counter.count("", &[])?;
    let marker = llama::MtmdContext::default_marker();
    let mut largest = 0;
    for image in images {
        largest = largest.max(counter.count(marker, std::slice::from_ref(image))?.saturating_sub(bare));
    }
    Ok(largest)
}

/// What a request needs from the sidecar: its prompt plus its answer, plus the one token the
/// engine keeps free (it refuses a total equal to the window, `n_tokens >= n_ctx`); and, for a
/// non-causal projector, its largest image's tokens as the micro-batch floor.
fn need_of(prompt: u64, max_tokens: u32, largest_image: Option<u64>) -> Result<VisionNeed, AdmissionRefused> {
    let tokens = prompt.saturating_add(u64::from(max_tokens)).saturating_add(1);
    let window = u32::try_from(tokens).ok().and_then(NonZeroU32::new).ok_or(AdmissionRefused::TooLarge { tokens })?;
    let ubatch_floor = match largest_image {
        Some(image) => u32::try_from(image).map_err(|_| AdmissionRefused::TooLarge { tokens: image })?,
        None => 0,
    };
    Ok(VisionNeed { window, ubatch_floor: NonZeroU32::new(ubatch_floor) })
}

/// Count the finished wire `body` for vision model `model`. Blocking: call off the runtime.
fn measure(model: &str, body: &Value, max_tokens: u32) -> Result<VisionNeed, AdmissionRefused> {
    let tokenizer = tokenizer_for(model)?;
    let chat = marked_chat(body)?;
    let prompt = request_tokens(&tokenizer.counter, &chat)?;
    let largest_image = if tokenizer.non_causal {
        Some(largest_image_tokens(&tokenizer.counter, &chat.images)?)
    } else {
        None
    };
    need_of(prompt, max_tokens, largest_image)
}

/// A request for the vision sidecar's model, as admission takes it.
pub struct VisionAsk<'a> {
    pub model: &'a str,
    /// The finished wire body, exactly as it will be sent.
    pub body: &'a Value,
    /// The answer the request asked for (`TextGenerationRequest::max_tokens`).
    pub max_tokens: Option<u32>,
    /// The request's own wait bound (`TextGenerationRequest::turn_bound`).
    pub turn_bound: Option<std::time::Duration>,
}

/// Admit a request for the vision sidecar's model: count it, record its need, and wait until the
/// sidecar serves a window that holds it, within `max(DEFAULT_SERVING_WAIT, its turn_bound)`.
/// Answers the need it was admitted at.
pub async fn admit(ask: VisionAsk<'_>) -> Result<VisionNeed, AdmissionRefused> {
    let model = ask.model;
    let max_tokens = ask.max_tokens.ok_or_else(|| AdmissionRefused::NoAnswerBudget { model: model.to_string() })?;
    let need = {
        let (body, model) = (ask.body.clone(), model.to_string());
        tokio::task::spawn_blocking(move || measure(&model, &body, max_tokens)).await??
    };
    // Held while it waits: the published need covers this request until the sidecar serves it.
    let _waiting = crate::inference::vision_demand::admit(model, need);
    let bound = crate::inference::turn_bound::effective_bound(crate::inference::llama_server::DEFAULT_SERVING_WAIT, ask.turn_bound);
    let started = std::time::Instant::now();
    let served = crate::inference::llama_server::await_serving_where(bound, |snap| {
        snap.sidecar_window_for(model).is_some_and(|window| window >= need.window.get())
    })
    .await;
    continuum_base::probe!(
        class = "vision.admission",
        model = model,
        need = need.window.get(),
        ubatch_floor = ?need.ubatch_floor,
        waited_ms = started.elapsed().as_millis() as u64,
        served = served.is_some(),
        "a vision request counted before any server saw it, admitted once the sidecar holds its need"
    );
    match served {
        Some(_) => Ok(need),
        None => Err(AdmissionRefused::NotServed { model: model.to_string(), need: need.window, waited: started.elapsed() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a sidecar window sized without the answer the request asked for (its
    // reply overflows), or at exactly prompt + answer (the engine refuses a total equal to the
    // window); a causal projector given a micro-batch floor; a need past u32 wrapped.
    #[test]
    fn the_need_is_prompt_plus_answer_plus_the_free_token() -> Result<(), AdmissionRefused> {
        let causal = need_of(875, 500, None)?;
        assert_eq!((causal.window.get(), causal.ubatch_floor), (1_376, None));
        let non_causal = need_of(875, 500, Some(810))?;
        assert_eq!(non_causal.ubatch_floor.map(NonZeroU32::get), Some(810));
        assert!(matches!(need_of(u64::from(u32::MAX), 1, None), Err(AdmissionRefused::TooLarge { .. })));
        Ok(())
    }

    // what this catches: a request with no declared answer budget given a default one at
    // admission (the guessed window this card deletes); it is refused, typed, before anything
    // is counted or sent.
    #[tokio::test]
    async fn a_request_without_max_tokens_is_refused() {
        let body = serde_json::json!({ "messages": [] });
        let refused = admit(VisionAsk { model: "vl", body: &body, max_tokens: None, turn_bound: None }).await;
        assert!(matches!(refused, Err(AdmissionRefused::NoAnswerBudget { ref model }) if model == "vl"), "{refused:?}");
    }
}
