//! The trainer on the node's in-process engine (IN-PROCESS-LEARNING.md L3, card 28aac827).
//!
//! Every bucket with pending examples learns through the engine's [`LearnPort`], one seat per bucket.
//! A pass starts a seat: the competence decision ([`super::in_place::decide`]) and a Measure sized for
//! her next lesson. From there the engine's own word drives it. Each [`Said`] on `learning/said`
//! reaches [`TrainingTriggerState::on_said`] through the trainer component, under the bucket's gate,
//! and the seat's next act follows from it: lease what was measured, tell the next lesson,
//! checkpoint, commit a saved generation, release. Nothing waits on the engine.
//!
//! The trainer owns every lease (genome `seat::lease_memory`), and the engine gets only
//! `LearningMemory` views over them. The journal's cursor moves only with a committed generation, so
//! a lesson too long for the seat, or a seat let go, never loses or replays what was learned.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use uuid::Uuid;

use super::durable::{Arrival, Generation, Position};
use super::in_place::{bucket_stem, decide, start, Decided, Decision, Pending};
use super::seat_run::{Heard, NotTold, SeatRun};
use super::{BucketKey, TrainingTriggerState};
use crate::genome::learner::example::learn_messages;
use crate::genome::learner::seat::{lease_memory_within, Authority, LeasedMemory, SeatRefusal};
use crate::inference::learning::{leased, Fit, LearnPort, Lesson, Measure, MemoryRow, Optimizer, PersonaId, Said, SeatId, SeatKind, ShadowSource, Sizing};
use crate::inference::training_admission::TrainingWait;
use crate::resources::{Ask, AskTicket, Free, LeaseGuard, ResourceKind};
use crate::inference::learning::FreshShadow;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;

use memory::RowsSeen;

/// The disk class the engine writes generations into and the trainer writes their manifests into.
const ENGINE_TRAIN: &str = "engine-train";

/// Why the trainer could not take a seat's next act.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OnEngineError {
    /// The training journal refused (the durable store's own failures are text).
    #[error("the training journal: {0}")]
    Journal(String),
    #[error("its memory was not leased: {0}")]
    Lease(SeatRefusal),
    /// The leases do not cover what the engine measured.
    #[error("its leases do not cover the measured memory: {0}")]
    Coverage(&'static str),
    #[error("the engine was not told: {0}")]
    Told(NotTold),
    #[error("the engine train dir: {0}")]
    TrainDir(#[source] std::io::Error),
    #[error("the generation's manifest: {0}")]
    Manifest(#[source] serde_json::Error),
    #[error("the manifest write ended without an answer: {0}")]
    Write(#[source] tokio::task::JoinError),
    /// The engine said what the seat never told: a fact the trainer cannot act on.
    #[error("{0}")]
    Unanswered(&'static str),
}

impl From<NotTold> for OnEngineError {
    fn from(not: NotTold) -> Self {
        OnEngineError::Told(not)
    }
}

/// One bucket's seat on the node engine.
struct EngineSeat {
    key: BucketKey,
    /// Her continuous self gene, held while she is resident, or a trait's credit seat, let go once nothing waits.
    kind: SeatKind,
    run: SeatRun<LeasedMemory>,
    signature: Option<crate::genome::signature::GeneSignature>,
    persona_name: String,
    binding: Arc<str>,
    /// The positions the bucket's newest committed generation holds: the floor every lesson starts at.
    checkpointed: HashMap<Uuid, u32>,
    /// The generation name of each Checkpoint told, oldest first: a Saved answers the oldest.
    names: VecDeque<String>,
    /// No more lessons for this seat (one was too long or refused): what it learned is saved and it
    /// is let go, and the next pass seats the bucket again sized for what waits.
    finishing: bool,
    /// The weight rows the engine measured for this seat: part of the whole seat a hold for memory
    /// waits for, since seating it again leases them again.
    weights: Vec<MemoryRow>,
}

/// What [`TrainingTriggerState::begin_seat`] starts a seat from: its bucket, the newest generation to
/// resume (none for a fresh shadow), the learning policy, how it is sized, and its provenance.
pub(super) struct BeginSeat<'a> {
    pub(super) key: &'a BucketKey,
    pub(super) generation: Option<&'a super::durable::LearnCheckpoint>,
    pub(super) policy: crate::genome::learner::policy::LearnPolicy,
    pub(super) sizing: Sizing,
    pub(super) signature: Option<crate::genome::signature::GeneSignature>,
    pub(super) persona_name: String,
    /// The positions the generation commits: the floor every lesson starts at.
    pub(super) checkpointed: HashMap<Uuid, u32>,
}

/// A generation the engine saved: where, how many optimizer steps it holds, and the positions it
/// commits.
struct Saved {
    into: PathBuf,
    steps: u64,
    positions: Vec<Position>,
}

/// Why a bucket is not seated again on the next pass.
enum HeldOff {
    /// The engine measured more than the whole governed device holds: a defect in the measurement,
    /// never memory to wait for. Seated again only on another node engine (the 5090, 2026-11-24: a
    /// fresh shadow measured at 428,581,700,665,600 VRAM bytes was measured again on every wake).
    Defect { engine: Weak<dyn LearnPort> },
    /// Short of memory: the whole seat was asked of the authority, and the bucket is held until the
    /// ask is granted. The grant becomes the bucket's reserve, and its seat's stages are carved from it
    /// with no second ask (Codex's contract, 2026-11-26). Dropping the hold withdraws the ask.
    Asked { ticket: AskTicket },
}

/// The seats the trainer holds on the node engine, and the buckets it holds off.
#[derive(Default)]
pub(crate) struct OnEngine {
    seats: parking_lot::Mutex<HashMap<SeatId, EngineSeat>>,
    held_off: parking_lot::Mutex<HashMap<BucketKey, HeldOff>>,
    /// Each bucket's granted reserve: what its ask was granted, carved stage by stage as its seat
    /// leases, and released (what is left of it) once the seat is seated or let go.
    reserves: parking_lot::Mutex<HashMap<BucketKey, Vec<LeaseGuard>>>,
    /// Each bucket's minted competence signature, with the rows it was minted from: minting embeds
    /// every example, so it is minted again only when the bucket's rows change (Codex on the 5090
    /// replay, 2026-11-25: a bucket decide() answered NotNow was re-embedded on every wake).
    signatures: parking_lot::Mutex<HashMap<BucketKey, (RowsSeen, crate::genome::signature::GeneSignature)>>,
    /// The pending buckets on a base this engine does not serve, as last said, with the base it
    /// served: said again only when either changes, so a node whose lessons were taken on another
    /// base says so once instead of seating nothing in silence (the M5, 2026-11-26: 1,454 examples
    /// keyed to Ornith-1.5-35B, Qwen3.6-35B served, no probe at all).
    unserved: parking_lot::Mutex<Option<(String, Vec<BucketKey>)>>,
}

/// The model the node's in-process engine serves now: `None` with no engine or nothing loaded. Asked
/// of the engine itself (the 5090, 2026-11-24: the trainer read the serving snapshot's model, said
/// no learning engine, and never seated).
pub(crate) async fn served_model() -> Option<String> {
    use crate::inference::llama_server::LlamaServerControl;
    let engine = crate::inference::in_process_engine::node_engine()?;
    match engine.active_model().await {
        Ok(model) => model,
        Err(why) => {
            continuum_base::probe!(class = "training.on_engine.model_unread", reason = %why, "the node engine could not say what it serves; nothing is seated this pass");
            None
        }
    }
}

/// The trainer's port: the node's in-process engine, once serving installed one.
pub(crate) fn port() -> Option<Arc<dyn LearnPort>> {
    crate::inference::in_process_engine::node_engine().map(|engine| engine as Arc<dyn LearnPort>)
}

#[path = "on_engine/memory.rs"]
mod memory;
#[path = "on_engine/said.rs"]
mod said;
#[path = "on_engine/seating.rs"]
mod seating;
#[path = "on_engine/answers.rs"]
mod answers;
#[path = "on_engine/generations.rs"]
mod generations;

use answers::next_lesson;

#[cfg(test)]
mod tests;

#[path = "on_engine/resident.rs"]
mod resident;
pub(crate) use resident::CONTINUOUS_TRAIT;
