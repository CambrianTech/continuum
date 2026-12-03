//! The OpenAI chat wire as llama-server receives it, read for VISION ADMISSION (card ea0cc485):
//! each inline image part of the finished request body rewritten to text holding one media
//! marker (as llama-server rewrites it before rendering), and each image's size read from its
//! header. The count itself is `vision_admission::request_tokens`.

use std::num::NonZeroU32;

use serde_json::Value;

#[derive(Debug, thiserror::Error)]
pub enum WireRefused {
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
}

/// One inline image's size, read from its header only: no pixel is decoded to size a request.
fn image_size(url: &str) -> Result<llama::ImageSize, WireRefused> {
    use base64::Engine;
    let Some((_, encoded)) = url.strip_prefix("data:").and_then(|rest| rest.split_once(";base64,")) else {
        return Err(WireRefused::ImageByUrl);
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded)?; // boundary: the OpenAI wire's inline image (a data URI), as llama-server receives it
    let (width, height) = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?.into_dimensions()?;
    match (NonZeroU32::new(width), NonZeroU32::new(height)) {
        (Some(width), Some(height)) => Ok(llama::ImageSize { width, height }),
        _ => Err(WireRefused::ZeroSize { width, height }),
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
pub fn marked_chat(body: &Value) -> Result<MarkedChat, WireRefused> {
    let marker = llama::MtmdContext::default_marker();
    let mut marked = body.clone();
    let messages = marked.get_mut("messages").and_then(Value::as_array_mut).ok_or(WireRefused::NoMessages)?;
    let mut images = Vec::new();
    for parts in messages.iter_mut().filter_map(|m| m.get_mut("content").and_then(Value::as_array_mut)) {
        for part in parts.iter_mut() {
            match part.get("type").and_then(Value::as_str) {
                Some("text") => {}
                Some("image_url") => {
                    let url = part.pointer("/image_url/url").and_then(Value::as_str).ok_or(WireRefused::ImageEmpty)?;
                    images.push(image_size(url)?);
                    *part = serde_json::json!({ "type": "text", "text": marker });
                }
                other => return Err(WireRefused::UncountablePart { kind: other.map(str::to_string) }),
            }
        }
    }
    let request = serde_json::to_string(&marked)?; // boundary: the chat request JSON the fork's template renders, llama-server's wire shape
    Ok(MarkedChat { request, images })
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
    fn each_image_becomes_one_marker_and_its_header_size() -> Result<(), WireRefused> {
        let body = describe(serde_json::json!({ "type": "image_url", "image_url": { "url": format!("data:image/png;base64,{}", png(64, 48)) } }));
        let chat = marked_chat(&body)?;
        let marker = llama::MtmdContext::default_marker();
        let mut expected = body.clone();
        expected["messages"][1]["content"][1] = serde_json::json!({ "type": "text", "text": marker });
        assert_eq!(serde_json::from_str::<Value>(&chat.request)?, expected);
        assert_eq!(chat.images.len(), 1);
        assert_eq!((chat.images[0].width.get(), chat.images[0].height.get()), (64, 48));

        let remote = describe(serde_json::json!({ "type": "image_url", "image_url": { "url": "https://x/y.png" } }));
        assert!(matches!(marked_chat(&remote), Err(WireRefused::ImageByUrl)));
        let empty = describe(serde_json::json!({ "type": "image_url", "image_url": {} }));
        assert!(matches!(marked_chat(&empty), Err(WireRefused::ImageEmpty)));
        let audio = describe(serde_json::json!({ "type": "input_audio", "input_audio": { "data": "x", "format": "wav" } }));
        assert!(matches!(marked_chat(&audio), Err(WireRefused::UncountablePart { ref kind }) if kind.as_deref() == Some("input_audio")));
        assert!(matches!(marked_chat(&serde_json::json!({})), Err(WireRefused::NoMessages)));
        Ok(())
    }
}
