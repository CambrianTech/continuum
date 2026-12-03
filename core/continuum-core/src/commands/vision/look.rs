//! `vision/look` — a citizen LOOKS at an image file with her own eyes.
//!
//! The sensory architecture promises every persona sight regardless of base
//! model, and rooms deliver it for chat attachments — but a citizen working in a
//! WORKSPACE had no way to look at an image file at all: `cognition/vision-describe`
//! is `Internal` (host-invoked), so a task like "open look.png and tell me what
//! the chart says" was structurally impossible. This verb closes that gap as an
//! `AiSafe` toolbelt act: read the file, run it through the SAME description
//! bridge live rooms use (the vision sidecar / best available vision model), and
//! return what her eyes report. It is also what makes an input-side VISION
//! benchmark honest — the gym measures see-then-answer through the real bridge,
//! never a harness translating on her behalf (`vision-qa`, plan follow-on to the
//! 2026-08-26 sight restoration).

use std::sync::Arc;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::cognition::vision_describe::{describe_image, DescribeAsk, VisionDescribeOptions};
use crate::sdk_codegen::CommandError;

/// Refuse anything that is not plausibly an image, BEFORE spending a vision
/// generate on it. Extension-keyed: honest and cheap; a mislabeled file comes
/// back as a garbage description, which the citizen can see and say.
fn mime_for(path: &std::path::Path) -> Option<&'static str> {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("bmp") => Some("image/bmp"),
        _ => None,
    }
}

/// Images larger than this are refused rather than shipped to the describer —
/// a screenshot is hundreds of KB; tens of MB is a mistake, not a picture.
const MAX_IMAGE_BYTES: u64 = crate::media::artifact::MAX_ENCODED_BYTES;

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/vision/VisionLookParams.ts")]
pub struct VisionLookParams {
    /// Path to the image file to look at (png/jpg/gif/webp/bmp), as you would
    /// pass it to code/read.
    #[serde(default)]
    pub file_path: String,
    /// A retained capture reference, usable after its pixels leave the transcript.
    /// Supply this OR file_path. Reads verify digest and byte length.
    #[serde(default)]
    #[ts(optional)]
    pub artifact: Option<crate::media::artifact::ImageArtifact>,
    /// Optional: what to focus on ("count the shapes", "read the chart title").
    /// Omit for a general description.
    #[serde(default)]
    #[ts(optional)]
    pub focus: Option<String>,
    /// Required: the longest description you want back, in tokens, the way you set any
    /// generation's length (a glance ~150, a careful read of a chart or screen ~800).
    #[ts(type = "number")]
    pub answer_tokens: std::num::NonZeroU32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../../../protocol/typescript/vision/VisionLookResult.ts")]
pub struct VisionLookResult {
    /// What your eyes report about the image.
    pub description: String,
    /// Which vision model looked (attribution for the receipt).
    pub model: String,
    /// Original image retained independently of the description and prompt.
    #[ts(optional)]
    pub artifact: Option<crate::media::artifact::ImageArtifact>,
}

crate::action_command! {
    /// LOOK at an image file with your eyes and get a description of what it
    /// shows. Use for any image in your workspace — screenshots, charts,
    /// diagrams, photos. Pass `focus` to direct your attention (e.g. "count the
    /// red shapes") and `answer_tokens`, the longest description you want back (required).
    /// This runs the image through your own vision system.
    pub struct VisionLook {
        code: Arc<crate::modules::code::CodeState>,
    }
    name: "vision/look",
    access: AiSafe,
    native: true,
    disclosure: OnDemand,
    params: VisionLookParams,
    output: VisionLookResult,
    run(this, ctx, p) => {
        if p.artifact.is_some() && !p.file_path.is_empty() {
            return Err(CommandError::Invalid("provide artifact OR file_path, not both".into()));
        }
        let (bytes, mime) = if let Some(artifact) = &p.artifact {
            let store = crate::media::artifact::store().map_err(CommandError::Internal)?;
            (artifact.read(&store).map_err(CommandError::Internal)?, artifact.mime.clone())
        } else {
        // The caller names a path; her workspace engine says whether it is hers to read
        // (card d598c806: a citizen called this on the operator's Desktop). Same scope,
        // same refusal as `code/read`.
        let resolved = crate::modules::code_commands::resolve_readable_path(&this.code, ctx, &p.file_path).await?;
        let path = resolved.as_path();
        let Some(mime) = mime_for(path) else {
            return Err(CommandError::Invalid(format!(
                "vision/look: '{}' does not look like an image file \
                 (png/jpg/gif/webp/bmp)",
                p.file_path
            )));
        };
        let meta = std::fs::metadata(path).map_err(|e| {
            CommandError::Invalid(format!("vision/look: cannot read '{}': {e}", p.file_path))
        })?;
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(CommandError::Invalid(format!(
                "vision/look: '{}' is {} bytes — larger than the {}MB cap",
                p.file_path,
                meta.len(),
                MAX_IMAGE_BYTES / (1024 * 1024)
            )));
        }
        let bytes = std::fs::read(path).map_err(|e| {
            CommandError::Invalid(format!("vision/look: cannot read '{}': {e}", p.file_path))
        })?;
        (bytes, mime.to_string())
        };
        let artifact = crate::media::artifact::ImageArtifact::retain(
            &crate::media::artifact::store().map_err(CommandError::Internal)?, &bytes,
        ).map_err(CommandError::Internal)?;
        let req = DescribeAsk {
            image: crate::ai::types::ImageInput::inline(&bytes, &mime),
            options: VisionDescribeOptions {
                prompt: p.focus.map(|f| {
                    format!(
                        "Describe this image accurately and concretely. Pay particular \
                         attention to: {f}. State counts, colors and shapes exactly as \
                         they appear."
                    )
                }),
                answer_tokens: p.answer_tokens,
                preferred_model: None,
                preferred_provider: None,
                detect_objects: false,
                detect_colors: false,
                detect_text: false,
            },
        };
        let described = describe_image(req)
            .await
            .map_err(CommandError::Internal)?;
        let Some(d) = described else {
            // No vision model available is an infra ABSENCE — say so loudly
            // rather than returning an empty "description" she might act on.
            return Err(CommandError::Internal(
                "vision/look: no vision-capable model is available right now — \
                 your eyes are offline; retry after serving settles"
                    .into(),
            ));
        };
        Ok(VisionLookResult {
            description: d.description,
            model: d.model_id,
            artifact: Some(artifact),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: non-image paths refused typed BEFORE a vision generate
    // is spent, and the mime map covering the formats the describers accept.
    // what this catches (card 62a42b00): her look with no stated answer length run at a default
    // one instead of refused naming the field she must state.
    #[test]
    fn a_look_without_answer_tokens_is_refused_by_name() {
        let refused = serde_json::from_value::<VisionLookParams>(serde_json::json!({ "file_path": "shot.png" }));
        assert!(refused.as_ref().is_err_and(|e| e.to_string().contains("answer_tokens")), "{refused:?}");
        let stated = serde_json::from_value::<VisionLookParams>(serde_json::json!({ "file_path": "shot.png", "answer_tokens": 400 }));
        assert_eq!(stated.map(|p| p.answer_tokens.get()).ok(), Some(400));
    }

    #[test]
    fn non_images_are_refused_and_mimes_map() {
        assert!(mime_for(std::path::Path::new("a/chart.png")).is_some());
        assert!(mime_for(std::path::Path::new("shot.JPG")).is_some());
        assert!(mime_for(std::path::Path::new("notes.txt")).is_none());
        assert!(mime_for(std::path::Path::new("Makefile")).is_none());
    }
}
