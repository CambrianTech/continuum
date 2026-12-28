//! What the engine actually is, read from the context it created (never from what was asked): the
//! one owner serving reads for the window, the batch and the sequence layout. Each snapshot names
//! the engine incarnation it was read from, so a reader retires a stale observation instead of
//! acting on an engine that is gone, and a driver that exits (or panics) says so.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use llama::KvCacheType;

use super::SchedulerConfig;

/// Which engine a snapshot came from: one per scheduler spawn in this process, rising.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Incarnation(u64);

impl Incarnation {
    pub(super) fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }

    /// A named incarnation, for a test that stands in for an engine's owner.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn fixture(n: u64) -> Self {
        Self(n)
    }

    pub fn get(self) -> u64 {
        self.0
    }

    /// Its key on the engine state topic: each engine in this process says its state under its own.
    pub fn key(self) -> continuum_sage::component::Key {
        continuum_sage::component::Key(u128::from(self.0))
    }
}

/// The engine's state on the node bus, keyed by incarnation ([`Incarnation::key`]): what it is, from starting to
/// stopped. Its one writer is the engine's driver thread; serving and the adapter read it.
pub const ENGINE_STATE: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("engine/state");

/// Settings the context was ASKED for that llama.cpp does not report back: the KV types are
/// requests. Never read as applied capability. (Flash attention is not a request: the scheduler
/// always enables it, and a context that cannot have it is refused, never made.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requested {
    pub type_k: KvCacheType,
    pub type_v: KvCacheType,
}

/// The applied geometry of one engine, as llama.cpp reports it from the created context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineGeometry {
    pub incarnation: Incarnation,
    /// The cells the context's pool holds, every resident mind's together.
    pub n_ctx: u32,
    /// The window the mind on the Core may use, all of it: what serving publishes as her usable context.
    pub n_ctx_seq: u32,
    /// Sequences the context holds, as it reports them: one, the mind's on the Core.
    pub n_seq_max: u32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    /// Minds that decode at once: always one (one mind decodes at a time).
    pub decoding: u32,
    pub requested: Requested,
    /// Each mind's KV is a block over her own host-mapped file that the device views in place (unified
    /// memory): holding a mind's whole window costs her file, not device memory, so every mind may be
    /// offered it. False where KV moves by row copy (a discrete GPU): there a mind's window is device
    /// memory reserved while she holds it, and offering every mind the whole window filled the device
    /// (the 5090, 2026-11-26: 8,026,980,352 KV bytes for one mind, learning's 12 to 36 MB seats refused).
    pub blocks_mapped: bool,
}

impl EngineGeometry {
    /// Read from the created context; only what it cannot report comes from the request.
    pub(super) fn applied(incarnation: Incarnation, ctx: &mut llama::Context<'_>, config: &SchedulerConfig) -> Self {
        Self {
            incarnation,
            n_ctx: ctx.n_ctx(),
            // her window: in a pool the context reports the whole pool as one sequence's, and no mind is offered that
            n_ctx_seq: ctx.n_ctx_seq().min(llama::ContextParams::allocated_n_ctx(config.n_ctx)),
            n_seq_max: ctx.n_seq_max(),
            n_batch: ctx.n_batch(),
            n_ubatch: ctx.n_ubatch(),
            decoding: 1,
            requested: Requested { type_k: config.type_k, type_v: config.type_v },
            blocks_mapped: llama::PersonaBlocks::storage_bytes(ctx) > 0 && llama::PersonaBlocks::storage_viewable(ctx),
        }
    }
}

impl EngineGeometry {
    /// How it holds its minds' KV: per mind only where her block is a host-mapped file the device views (unified memory).
    pub fn holding(&self) -> crate::inference::weight_residency::KvHolding {
        match self.blocks_mapped {
            true => crate::inference::weight_residency::KvHolding::PerMind,
            false => crate::inference::weight_residency::KvHolding::Shared,
        }
    }
}

/// The engine as serving sees it.
#[derive(Debug, Clone)]
pub enum EngineState {
    /// Spawned; its context is not made yet.
    Starting(Incarnation),
    /// Its context is made: this is what it is.
    Ready(EngineGeometry),
    /// Its context was refused; no turn runs on this incarnation.
    Refused { incarnation: Incarnation, reason: Arc<str> },
    /// Its driver has exited (its last handle dropped, or a panic unwound it): no turn runs on this
    /// incarnation, and nothing it published before is current.
    Stopped(Incarnation),
    /// Its device failed a compute and its driver ended every turn and exited: no step runs on this
    /// incarnation's context again, and serving recreates the engine.
    Faulted { incarnation: Incarnation, reason: Arc<str> },
}

impl EngineState {
    pub fn incarnation(&self) -> Incarnation {
        match self {
            Self::Starting(incarnation) | Self::Refused { incarnation, .. } | Self::Stopped(incarnation) | Self::Faulted { incarnation, .. } => *incarnation,
            Self::Ready(geometry) => geometry.incarnation,
        }
    }

    /// The geometry, only while the engine is serving.
    pub fn ready(&self) -> Option<&EngineGeometry> {
        match self {
            Self::Ready(geometry) => Some(geometry),
            Self::Starting(_) | Self::Refused { .. } | Self::Stopped(_) | Self::Faulted { .. } => None,
        }
    }

    /// Whether this incarnation is or will be serving: false once its context was refused, its driver
    /// exited or its device failed, so its owner replaces it.
    pub fn lives(&self) -> bool {
        match self {
            Self::Starting(_) | Self::Ready(_) => true,
            Self::Refused { .. } | Self::Stopped(_) | Self::Faulted { .. } => false,
        }
    }
}

/// Owned by the driver thread: when it exits by any path, including a panic unwinding it, a
/// `Starting` or `Ready` it left behind becomes `Stopped`. A `Refused` or `Faulted` keeps its reason.
pub(super) struct StopsOnExit<'s> {
    pub(super) state: &'s continuum_sage::component::State<EngineState>,
    pub(super) incarnation: Incarnation,
}

impl Drop for StopsOnExit<'_> {
    fn drop(&mut self) {
        let incarnation = self.incarnation;
        self.state.change(|state| match state {
            EngineState::Starting(_) | EngineState::Ready(_) => {
                *state = EngineState::Stopped(incarnation);
                true
            }
            EngineState::Refused { .. } | EngineState::Stopped(_) | EngineState::Faulted { .. } => false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: two engines in one process sharing an incarnation, so serving cannot tell
    // a snapshot of the engine that is gone from one of the engine that replaced it.
    #[test]
    fn each_engine_spawn_is_a_later_incarnation() {
        let first = Incarnation::next();
        let second = Incarnation::next();
        assert!(second > first);
        assert_eq!(EngineState::Starting(second).incarnation(), second);
    }

    // what this catches (Codex on #6150): a driver that exited or panicked leaving its last Ready
    // in the watch, so serving grants turns to an engine that is gone; and a Refused reason
    // overwritten on the way out.
    #[test]
    fn an_exiting_driver_leaves_stopped_never_a_stale_ready_and_keeps_a_refusal() {
        let incarnation = Incarnation::next();
        let source = continuum_sage::component::Source::on(&continuum_sage::component::Bus::new(), ENGINE_STATE, incarnation.key(), "test-engine").expect("test: the first claim");
        let state = continuum_sage::component::State::of(source, EngineState::Starting(incarnation));
        let seen = state.reader();
        drop(StopsOnExit { state: &state, incarnation });
        assert!(matches!(*seen.now(), EngineState::Stopped(i) if i == incarnation));
        assert!(seen.now().ready().is_none());

        let reason: Arc<str> = "the context was refused".into();
        state.replace(EngineState::Refused { incarnation, reason });
        drop(StopsOnExit { state: &state, incarnation });
        assert!(matches!(&*seen.now(), EngineState::Refused { reason, .. } if &**reason == "the context was refused"));

        // A panic unwinding the driver drops the guard the same way.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            state.replace(EngineState::Starting(incarnation));
            let _stops = StopsOnExit { state: &state, incarnation };
            panic!("the driver failed");
        }));
        assert!(panicked.is_err());
        assert!(matches!(*seen.now(), EngineState::Stopped(_)));
    }
}
