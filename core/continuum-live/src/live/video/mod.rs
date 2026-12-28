//! Video: frame sources and (under `avatar-3d`) the headless Bevy avatar
//! renderer with its GPU→GPU frame converters.
//!
//! `avatar_types` (Emotion, Gesture, slot/resolution constants) is ungated — it is
//! vocabulary, not rendering. Everything that links bevy/wgpu sits behind the
//! `avatar-3d` cargo feature (see core/continuum-core/Cargo.toml). The Metal converter is the
//! `metal` backend's adapter: it is in a build that has avatars, calls and `metal`, and which
//! builds turn `metal` on is the build profile's statement (tools/scripts/lib/core-features.sh).

pub mod avatar_types;
#[cfg(feature = "avatar-3d")]
pub mod bevy_renderer;
pub mod generator;
#[cfg(feature = "avatar-3d")]
pub mod memory_reporter;
#[cfg(all(feature = "avatar-3d", feature = "livekit-webrtc", feature = "metal"))]
pub mod metal_gpu_convert;
pub mod source;
#[cfg(feature = "avatar-3d")]
pub mod wgpu_gpu_convert;
