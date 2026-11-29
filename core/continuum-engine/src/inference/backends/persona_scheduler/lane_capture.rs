//! Where a lane's decisions are captured (docs/architecture/SELECTION.md; Joel, 2026-11-29: "iterate on real runs").
//! The durable sink is `continuum-capture`'s, which depends on this crate, so the engine cannot build it: the engine's
//! owner passes it in at construction (`InProcessEngine::new`), and it travels with the launch, the backend's config and
//! the scheduler's to the lane, which captures through it (Codex on c79ed4ffaf: explicit, never a node-wide global).
//! Two decisions are captured: which mind steps (the lane) and how her prefill chunk is sized (the chunk race), each to
//! its own sink. `LaneCapture::none()` captures nothing and costs nothing.

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::Sink;
use continuum_sage::decide::cases::chunk::Chunk;
use continuum_sage::decide::cases::lane::Lane;

/// A lane's decision captures, attached or not.
#[derive(Clone, Default)]
pub struct LaneCapture(Option<Sinks>);

/// The lane's two decisions' sinks.
#[derive(Clone)]
pub struct Sinks {
    pub lane: Sink<Lane<PersonaId>>,
    pub chunk: Sink<Chunk>,
}

impl LaneCapture {
    /// Capture through `sinks`.
    pub fn to(sinks: Sinks) -> Self {
        Self(Some(sinks))
    }

    /// Capture nothing.
    pub fn none() -> Self {
        Self(None)
    }

    /// The sinks, if attached.
    pub fn sinks(&self) -> Option<&Sinks> {
        self.0.as_ref()
    }
}

impl std::fmt::Debug for LaneCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "LaneCapture(attached)" } else { "LaneCapture(none)" })
    }
}

/// Two captures are the same when they are the same sinks (or both none): a launch's identity, never the sinks' state.
impl PartialEq for LaneCapture {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(ours), Some(theirs)) => std::sync::Arc::ptr_eq(&ours.lane, &theirs.lane) && std::sync::Arc::ptr_eq(&ours.chunk, &theirs.chunk),
            (None, None) => true,
            _ => false,
        }
    }
}

impl Eq for LaneCapture {}
