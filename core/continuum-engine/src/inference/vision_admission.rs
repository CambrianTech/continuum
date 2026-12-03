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
    #[error("an image arrived by url, not inline: its size cannot be read without fetching it")]
    ImageByUrl,
    #[error("an image part carries no url")]
    ImageEmpty,
    #[error("a part of type {kind:?} cannot be counted by the vision sidecar's projector")]
    UncountablePart { kind: Option<String> },
    #[error("the request body has no messages array to count")]
    NoMessages,
    #[error("the marked request could not be encoded for the count: {0}")]
    Encode(#[from] serde_json::Error),
    #[error("an image's base64 is invalid: {0}")]
    Base64(#[from] base64::DecodeError),
    #[error("an image's header is unreadable: {0}")]
    Header(#[from] image::ImageError),
    #[error("an image's format could not be read: {0}")]
    Format(#[from] std::io::Error),
    #[error("an image has a zero dimension ({width}x{height})")]
    ZeroSize { width: u32, height: u32 },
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
    tokenizers.insert(model.to_string(), opened.clone());
    Ok(opened)
}

/// One inline image's size, read from its header only: no pixel is decoded to size a request.
fn image_size(url: &str) -> Result<llama::ImageSize, AdmissionRefused> {
    use base64::Engine;
    let Some((_, encoded)) = url.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")) else {
        return Err(AdmissionRefused::ImageByUrl);
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)?;
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?.into_dimensions()?;
    match (NonZeroU32::new(width), NonZeroU32::new(height)) {
        (Some(width), Some(height)) => Ok(llama::ImageSize { width, height }),
        _ => Err(AdmissionRefused::ZeroSize { width, height }),
    }
}

/// A chat request as llama-server renders it: each image part rewritten to text holding one
/// media marker, and the images' sizes in marker order.
pub struct MarkedChat {
    /// The OpenAI chat request JSON, images as markers.
    pub request: String,
    pub images: Vec<llama::ImageSize>,
}

/// Mark the finished wire `body`: every `image_url` part becomes `{"type":"text","text":marker}`
/// and its size is read from its header. Any other non-text part cannot be counted and is refused.
fn marked_chat(body: &Value) -> Result<MarkedChat, AdmissionRefused> {
    let marker = llama::MtmdContext::default_marker();
    let mut marked = body.clone();
    let messages = marked.get_mut("messages").and_then(Value::as_array_mut).ok_or(AdmissionRefused::NoMessages)?;
    let mut images = Vec::new();
    for parts in messages.iter_mut().filter_map(|m| m.get_mut("content").and_then(Value::as_array_mut)) {
        for part in parts.iter_mut() {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {}
                Some("image_url") => {
                    let url = part.pointer("/image_url/url").and_then(Value::as_str).ok_or(AdmissionRefused::ImageEmpty)?;
                    images.push(image_size(url)?);
                    *part = serde_json::json!({ "type": "text", "text": marker });
                }
                other => return Err(AdmissionRefused::UncountablePart { kind: other.map(str::to_string) }),
            }
        }
    }
    Ok(MarkedChat { request: serde_json::to_string(&marked)?, images })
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
    crate::inference::vision_demand::observe(model, need);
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

    fn png(width: u32, height: u32) -> String {
        use base64::Engine;
        let mut bytes = Vec::new();
        image::RgbImage::new(width, height)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("an in-memory png encodes");
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn describe(image_part: Value) -> Value {
        serde_json::json!({
            "model": "vl",
            "max_tokens": 500,
            "messages": [
                { "role": "system", "content": "be brief" },
                { "role": "user", "content": [ { "type": "text", "text": "Describe this image." }, image_part ] },
            ],
        })
    }

    // what this catches: a request counted without its image (no marker, so the projector never
    // sees it), with its size taken from anything but its own header, or with the rest of the body
    // altered (the template must render what the server renders); and an image the count cannot
    // size (a remote url, no url, audio) admitted on a guess instead of refused.
    #[test]
    fn each_image_becomes_one_marker_and_its_header_size() -> Result<(), AdmissionRefused> {
        let body = describe(serde_json::json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", png(64, 48)) } }));
        let chat = marked_chat(&body)?;
        let marker = llama::MtmdContext::default_marker();
        let mut expected = body.clone();
        expected["messages"][1]["content"][1] = serde_json::json!({ "type": "text", "text": marker });
        assert_eq!(serde_json::from_str::<Value>(&chat.request)?, expected);
        assert_eq!(chat.images.len(), 1);
        assert_eq!((chat.images[0].width.get(), chat.images[0].height.get()), (64, 48));

        let remote = describe(serde_json::json!({ "type": "image_url", "image_url": { "url": "https://x/y.png" } }));
        assert!(matches!(marked_chat(&remote), Err(AdmissionRefused::ImageByUrl)));
        let empty = describe(serde_json::json!({ "type": "image_url", "image_url": {} }));
        assert!(matches!(marked_chat(&empty), Err(AdmissionRefused::ImageEmpty)));
        let audio = describe(serde_json::json!({ "type": "input_audio", "input_audio": { "data": "x", "format": "wav" } }));
        assert!(matches!(marked_chat(&audio), Err(AdmissionRefused::UncountablePart { ref kind }) if kind.as_deref() == Some("input_audio")));
        assert!(matches!(marked_chat(&serde_json::json!({})), Err(AdmissionRefused::NoMessages)));
        Ok(())
    }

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
        let body = describe(serde_json::json!({ "type": "text", "text": "x" }));
        let refused = admit(VisionAsk { model: "vl", body: &body, max_tokens: None, turn_bound: None }).await;
        assert!(matches!(refused, Err(AdmissionRefused::NoAnswerBudget { ref model }) if model == "vl"), "{refused:?}");
    }
}
