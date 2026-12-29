//! One reconcile pass: what it runs inside and how it ended.
use super::*;

/// Outcome of one reconcile pass. The daemon logs/publishes against this; it is
/// exhaustive so a new state can't be silently dropped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnsureOutcome {
    /// Guarded request lost its intent before lifecycle admission; no mutation.
    Superseded,
    /// The desired model was already being served — no relaunch.
    AlreadyServing,
    /// We (re)spawned and the server became ready serving `model`.
    Spawned { model: String },
    /// We could not bring the desired model up; `reason` says why (display-only).
    Degraded { reason: String },
}

/// The reconcile an ensure runs inside: whether its intent is still current, and the serving
/// operation holding the lifecycle gate (an in-place gene change decides its memory inside it).
#[derive(Clone, Copy)]
pub struct Reconciling<'a> {
    pub current: &'a ServingLifecycleCheck<'a>,
    pub operation: &'a crate::inference::serving_lifecycle::ServingOperation,
}
