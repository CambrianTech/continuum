//! `media` — the efficient, compute-once, share-many media substrate.
//!
//! A media artifact (image/frame/audio) is a **CBAR VideoFrame**: one source
//! keyed by its content hash, whose expensive DERIVATIVES are computed at most
//! once and shared zero-copy across every consumer and persona:
//! - scaled sizes (a mipmap chain of standard thumbnails) + arbitrary scale/crop,
//! - the CV aids (YOLO / semseg / OCR) that let a non-vision model perceive,
//! - the text description (`cognition::vision_describe`, already content-addressed),
//! - the vision-encode embedding / KV ("preserve one KV cache"),
//! - for audio: the transcription + features.
//!
//! The compute-once/share-many cache is [`runtime::SharedCompute`](crate::runtime::SharedCompute)
//! — the runtime's CBAR_VideoFrame analog (`get_or_compute(scope, key, fut) ->
//! Arc<T>`). Scope = the content hash, so two personas looking at the same frame
//! share ALL of its derivatives. We build ON that cache, never a parallel one
//! ([[media-is-compute-once-zero-copy-hardware-grade]],
//! [[embeddings-are-per-content-computed-once-shared]]).
//!
//! A per-persona projection then only SELECTS the right cached derivative for a
//! persona's model + adapter (threaded by reference), never recomputes and never
//! clamps ([[perception-feedback-must-not-blow-rag]]).
//!
//! This module starts with [`image_ops`] — the canvas-style scale/crop primitive
//! every scaled cell / mip level is built from — and [`frame`], the content-hash
//! `MediaFrame` that caches derivatives on `SharedCompute` (compute-once, shared).

pub mod artifact;
pub mod camera_files; // the files a camera's producer fills, made by the core
pub mod channels;
pub mod clock; // the one clock what is seen and heard here is compared on
pub mod frame;
pub mod frame_block; // the camera's block, mapped and claimed
pub mod hearing;
pub mod image_ops;
#[cfg(test)]
mod luma_watch;
pub mod luma_ring;
pub mod noticing;
pub mod openings;
pub mod perception_buffer;
mod camera_view;
mod camera_selection;
pub use camera_selection::{CameraMoment, CameraSelection, ChosenView, NoticedViews};
mod plane_ops;
pub mod perception_ingest;
pub mod perception_registry;
pub mod projection;
pub mod rings;
pub mod seen; // what her sight says and how a view landed in her stream
pub mod voice_ring;
pub mod voice_ring_file; // the file a voice's samples live in, made by the core

pub use frame::{FrameDescriber, MediaFrame};
pub use perception_buffer::{
    LookFidelity, LookImage, LookScope, Observation, ParticipantId, Percept, PerceptionBuffer, VideoSource,
};
pub use perception_registry::{
    install_audience, registry as perception_registry, Refused as FrameRefused, AMBIENT_PERCEPTION_SIZE,
};
pub use projection::{project_image, MediaResolution, ProjectedMedia};
