//! What one engine step of a given width costs on one serving key: the measured owner that replaces
//! the decode knee's model-only curve (`decode_knee`).
//!
//! The decode knee was keyed by model alone, fed only by the llama-server SSE path, and answered an
//! unmeasured model with another model's knee (the M5, 2026-12-21 05:13Z: no Qwen4 curve, so the
//! box's lowest knee, Qwen3.8-27B's 2, clamped the plan). Here a cost belongs to one [`ServingKey`]
//! (model file, quantization, engine build, backend and KV layout, device), an unmeasured key is
//! [`WidthVerdict::Unmeasured`] and borrows nothing, and a width wins only on independent,
//! replicated windows at a matched stratum, with its uncertainty and its out-of-sample error said.
//!
//! The engine's record worker folds each batch step once (never once per member) into a
//! [`WindowAccumulator`]; a closed window becomes a [`Window`] in the [`Profile`].

pub mod key;
pub mod observation;
pub mod profile;
pub mod verdict;

pub use key::{DeviceKey, EngineKey, ServingKey};
pub use observation::{ActiveKind, ActiveMix, BatchObservation, ObservationRefused, Stratum, WorkMix};
pub use profile::{BucketStat, Nanos, Profile, Window, WindowAccumulator};
pub use verdict::{Comparison, WidthVerdict};
