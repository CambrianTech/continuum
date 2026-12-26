//! LearnPort: how the trainer reaches the persona engine to learn in place (IN-PROCESS-LEARNING.md,
//! "How the trainer reaches it"; agreed on airc with Codex and Cormac, 2026-11-24).
//!
//! The trainer and the engine are disconnected parts. The trainer TELLS the engine a [`Learning`]
//! on the engine's one queue, beside her turns, and never awaits an answer. The engine PUBLISHES what
//! became of each seat, step and checkpoint on one bus stream, [`LEARNING_SAID`], every [`Said`]
//! naming its seat; the trainer hears it as a SAGE input and routes by seat, and an observer or a
//! replay hears the same feed. The engine owns no cadence: the trainer decides when to learn,
//! checkpoint and release.
//!
//! Memory is leased by the trainer and only checked by the engine (Codex on #6254). The trainer owns
//! every lease guard: dropping one releases through the resource authority, which takes its governor
//! lock, so it must never happen on the serving thread. A command carries non-owning, fail-closed
//! views of those leases (the optimizer's [`OptimizerLease`], a lesson's [`ReplyAdmission`]); native
//! code consults them before it allocates. The trainer releases its guards when it hears the step or
//! the seat end on [`LEARNING_SAID`], whatever ended it: an outcome, a refusal, a dropped command or a
//! quarantine's release.
//!
//! No engine is a typed [`Unavailable`] that returns the command to the trainer, which still owns its
//! guards; never a fallback to another path.

mod kept;
mod memory;
mod tile_line;
pub use kept::{Filled, Frontier, Keeping, KeptRefusal, KeptWalk, WalkBinding, Written, WrittenOff};
pub use memory::LearningMemory;
pub use tile_line::TileLine;

use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;

pub use continuum_persona_engine::persona::PersonaId;
pub use continuum_persona_engine::residency::{Basis, Price};
use continuum_flow::dataflow::TopicName;
use crate::resources::ResourceKind;
// The seam's own vocabulary: a caller names the guards and the optimizer through it, never through llama.
pub use llama::{BufferType, MemoryRole, MemoryRow, Optimizer, OptimizerLease, ReplyAdmission, Slot};

/// The engine's one learning stream: every [`Said`], from its one producer (Cormac on #6254).
pub const LEARNING_SAID: TopicName = TopicName("learning/said");

/// One shadow seated for one mind: the adapter she learns into while it is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SeatId(pub uuid::Uuid);

/// One learning step the trainer asked for, so its outcome is told apart from every other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StepId(pub uuid::Uuid);

/// What the trainer tells the engine, in this order for a seat: Measure, Load, Seat, each after the
/// trainer leased what the step before measured; then Learn and Checkpoint as it chooses; then
/// Release.
///
/// Native measurement needs the serving context, which only the engine thread holds, and leasing
/// takes the resource authority's lock, which the engine thread must never wait on (Codex on
/// #6254): so the engine measures and the trainer leases. And native code measures a shadow's
/// optimizer only once the shadow is loaded and attached (`opt_untrainable`, the check every
/// training entry makes): so its weights are measured and leased first, then loaded, then the
/// optimizer and workspace are measured and leased.
pub enum Learning {
    /// Measure what loading `shadow` for `mind` would hold, allocating nothing. Says
    /// [`SeatState::Measured`].
    Measure(Measure),
    /// Load the measured shadow, under the weights lease the trainer took, and measure what its
    /// optimizer and the lesson it was sized for would hold within `fit`. Says [`SeatState::Loaded`].
    Load { seat: SeatId, fit: Fit },
    /// Seat the loaded shadow under the optimizer and workspace leases the trainer took for it.
    Seat(Seat),
    /// Learn one lesson into a seated shadow.
    Learn(Learn),
    /// Save the seat's shadow as a generation in the directory `into`: its weights (`adapter.gguf`)
    /// and its optimizer state (`optimizer.gguf`), the state bound to `binding`, which the trainer
    /// also records in the generation's manifest, as llama-server's checkpoint did. The trainer owns
    /// the directory, its manifest and its durable commit.
    Checkpoint { seat: SeatId, into: PathBuf, binding: Arc<str> },
    /// Let the seat go: its optimizer and its lease are released once native code frees them.
    Release { seat: SeatId },
    /// Page a seated shadow's optimizer out between lessons: it stays seated, its next lesson faults it back
    /// (a yield that is a page move, never a checkpoint and a seating). Says [`SeatState::Demoted`].
    Demote { seat: SeatId },
}

/// A seat to measure: whose, which shadow, how it learns, and the lesson it is sized for.
pub struct Measure {
    pub seat: SeatId,
    pub mind: PersonaId,
    pub shadow: ShadowSource,
    pub optimizer: Optimizer,
    /// The lesson the seat is sized for (Cormac on #6255): the port renders it with her template
    /// and sizes the workspace at the whole rendered lesson, the most a reply on it can be. A later,
    /// longer lesson is [`StepOutcome::TooLong`].
    pub sized_for: Lesson,
}

/// What every mind grows to learn as she works (MIND-PARTS §8c, "Her shadow is a part of her unit"): her shadow's
/// shape and its step's rate, given the engine at start by her genome's policy owner (`learn_policy`), never chosen
/// here. Each mind's shadow is seeded by her own id.
#[derive(Debug, Clone)]
pub struct InWorkPolicy {
    pub rank: u32,
    pub alpha: f32,
    /// GGUF tensor names (`attn_q`, `attn_v`, ...).
    pub targets: Vec<String>,
    /// The blocks adapted, counted from the top; 0 adapts every block.
    pub top_layers: u32,
    pub optimizer: Optimizer,
}

/// The most a seat's optimizer and workspace may lease of each kind: what the resource authority
/// governs of it less the seat's own weights (the trainer reads it from what is free when it tells
/// Load). The engine sizes the lesson rows a seat learns within it: the whole lesson when it fits,
/// otherwise fewer, the lesson collapsed to them through the context codec at each Learn
/// (`lesson::render_within`). A seat past it with the reply alone is measured as it is: past the whole
/// governed kind, the trainer holds it as a defect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub vram: u64,
    pub ram: u64,
}

/// The bytes of `kind` that `rows` lease: device rows are VRAM and host rows RAM, counted only for a role that
/// leases ([`MemoryRole::leases`]: a shared buffer's growth, never its whole requirement or what it holds), and no
/// seat row leases disk. The one
/// counting rule (Codex, 2026-11-26: two counters would disagree): the trainer's lease and hold and
/// the engine's fit count by it. `None` when the rows overflow a byte count.
pub fn leased<'a>(rows: impl IntoIterator<Item = &'a MemoryRow>, kind: ResourceKind) -> Option<u64> {
    let host = match kind {
        ResourceKind::Vram => false,
        ResourceKind::Ram => true,
        ResourceKind::Disk(_) => return Some(0),
    };
    rows.into_iter()
        .filter(|row| row.host == host && row.role.leases())
        .try_fold(0u64, |sum, row| sum.checked_add(row.bytes))
}

/// A loaded seat, under the optimizer and workspace leases the trainer took for it.
pub struct Seat {
    pub seat: SeatId,
    /// A non-owning view of the optimizer's lease: native code asks it before each allocation.
    pub lease: Box<dyn OptimizerLease>,
}

/// A fresh shadow's shape, all of it explicit: the engine writes it on her resident weights from
/// exactly these fields and fills none in.
#[derive(Debug, Clone, PartialEq)]
pub struct FreshShadow {
    pub name: String,
    pub rank: u32,
    pub alpha: f32,
    pub targets: Vec<String>,
    pub top_layers: u32,
    pub seed: u32,
}

/// Where a seat's shadow comes from (Cormac on #6254). Either way the engine makes it on her resident
/// weights.
pub enum ShadowSource {
    /// A new shadow the engine creates from its geometry.
    Fresh(FreshShadow),
    /// A generation a checkpoint saved: its weights, and its optimizer state when the generation
    /// carries one. The seat's [`SeatState::Seated`] says which came back.
    Generation(PathBuf),
}

/// How a lesson's walk runs: at the plan its seat is priced at, or resuming the walk a stop kept, whose own plan it
/// then is. A kept walk can never be told under another plan than the one it was walked under.
pub enum Plan {
    Priced {
        /// The reply rows one tile learns at once: sized by the trainer from the bytes her elastic workspace lease
        /// holds now, so it grows when the governor offers room and shrinks when it asks some back.
        tile: std::num::NonZeroU32,
        /// The lesson rows the seat was loaded within ([`SeatState::Loaded`]'s `lesson_rows`): the port renders
        /// the lesson within them, so it learns exactly what the seat was measured for.
        within: std::num::NonZeroU32,
    },
    /// The walk kept at this lesson's position ([`KeptWalk::read`]), and the seat's shadow as the trainer knows it
    /// now. The trainer tells it only once Measure priced its tile and rows; the engine resumes it where every part
    /// of its binding is the same, and otherwise learns the lesson from its first unit under the same plan.
    Resume { from: KeptWalk, shadow: Basis },
}

/// Where a walk's last complete frontier is kept: memory the node granted, and the one part of a walk's binding the
/// engine cannot say ([`WalkBinding::shadow`]: the seat's generation and committed steps, as the trainer knows them).
/// The trainer writes the memory at a stop ([`Keeping::write`]).
pub struct Keeps {
    pub memory: Arc<Keeping>,
    pub shadow: Basis,
}

impl Plan {
    pub fn tile(&self) -> std::num::NonZeroU32 {
        match self {
            Plan::Priced { tile, .. } => *tile,
            Plan::Resume { from, .. } => from.frontier().tile,
        }
    }

    pub fn within(&self) -> std::num::NonZeroU32 {
        match self {
            Plan::Priced { within, .. } => *within,
            Plan::Resume { from, .. } => from.frontier().within,
        }
    }
}

/// One lesson for a seated shadow, admitted by its workspace admission.
pub struct Learn {
    pub seat: SeatId,
    pub step: StepId,
    pub lesson: Lesson,
    pub plan: Plan,
    /// A non-owning view of this step's workspace lease: native code asks it before the workspace grows.
    pub admission: Box<dyn ReplyAdmission>,
    /// Where the walk's frontier is kept, when the node granted the memory; without it the walk is not kept.
    pub keeps: Option<Keeps>,
}

/// One lesson as the engine learns it: the conversation she was served and the reply to learn. The
/// engine renders it with her chat template. Assistant messages marked `"train": false` are
/// context; the last assistant message is the reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Lesson {
    pub messages: Vec<serde_json::Value>,
    /// The tools she was offered, as served (none for a conversation without tools).
    pub tools: Option<serde_json::Value>,
}

/// What the engine says on [`LEARNING_SAID`], in the order it happened to each seat. The stream is
/// bounded by what the trainer told: the engine says one state per Measure, Load, Seat and Release, one outcome
/// per Learn and one per Checkpoint, and nothing on its own, so the trainer that tells at its own
/// cadence also sets how much can wait in it. A Learn whose reply began says what its walk cost just before its
/// outcome; a Load, a Seat and a Checkpoint say what they cost just after theirs. A Generation answers the
/// Checkpoints of its seat in the order they were told.
#[derive(Debug, Clone, PartialEq)]
pub enum Said {
    Seat { seat: SeatId, state: SeatState },
    /// What the walk of `step`'s reply cost the Core, said before its outcome.
    Walked { seat: SeatId, step: StepId, walked: Walked },
    /// The engine thread's time on one Load, Seat or Checkpoint of the seat, its wait to be worked not in it.
    Worked { seat: SeatId, work: SeatWork, took: std::time::Duration },
    Step { seat: SeatId, step: StepId, outcome: StepOutcome },
    Generation { seat: SeatId, outcome: GenerationOutcome },
}

/// Where a seat stands.
#[derive(Debug, Clone, PartialEq)]
pub enum SeatState {
    /// Told before any turn of hers on this Core: unmeasured and holding nothing until her first turn is admitted, when
    /// Measured (or Refused) follows. Said once, so the trainer holds no memory for a seat that waits on her.
    AwaitsHerTurn,
    /// Measured: lease `weights`, then tell Load. Nothing is allocated yet.
    Measured { weights: Vec<MemoryRow> },
    /// Loaded (its weights held) and priced for the largest tile within the Load's fit: lease the price's
    /// optimizer and workspace, then tell Seat. A reply longer than the seat was measured for is
    /// [`StepOutcome::TooLong`], and every Learn carries `lesson_rows` as its `within`.
    Loaded {
        price: Price<MemoryRow>,
        /// What a tile's workspace takes of the device from one row to the widest the engine runs: what an elastic
        /// workspace is declared from, and each lesson's tile sized by.
        workspace: TileLine,
        lesson_rows: std::num::NonZeroU32,
    },
    /// Retained: lessons may be learned into it.
    Seated { optimizer: OptimizerStart },
    /// Still seated, its optimizer paged out: `resident` bytes of it remain in memory, as the OS measured after the
    /// demote. What its optimizer lease may shrink to; its next lesson faults the rest back.
    Demoted { resident: u64 },
    /// Ended with nothing held: the trainer may release every guard for the seat. Said only once
    /// the engine dropped its last native reference to the shadow.
    Refused { why: Arc<str> },
    /// The command was not applied and the seat is as it was, still holding what it held (an
    /// out-of-order or repeated command, or a retain native code refused): keep every guard (Codex
    /// on #6254).
    Kept { why: Arc<str> },
    /// Released: native code freed its optimizer and the engine dropped its last reference to the
    /// shadow before saying so; the trainer may release every guard.
    Released,
    /// Release failed. The engine still holds the shadow and a later explicit release may retry.
    ReleaseRefused { why: Arc<str> },
    /// A step's restoration was not confirmed: the engine holds the seat until it proves the
    /// optimizer and workspace released.
    Quarantined { why: Arc<str> },
}

/// How a seated shadow's optimizer starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptimizerStart {
    /// Its moments came back from the generation it was seated from.
    Restored,
    /// It starts cold: a fresh shadow, or a generation whose weights were reloaded with cold moments
    /// (one saved without optimizer state, or any generation until the optimizer restore lands).
    Cold,
}

/// The work of a seat apart from its lessons, whose cost the engine says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatWork {
    Load,
    Seat,
    Checkpoint,
}

/// What a lesson's walk cost: its units, the Core visits they ran in, and their own time on the Core as the engine
/// measured each. Neither the time the walk was open between visits, while turns were served, nor the time its
/// visits spent binding its stream back (`moving`) is in `compute`: a seat's tenure is its compute, never the wall
/// time its lesson spanned or what the node's swaps cost (Cormac, card d9dc6a8b).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Walked {
    pub units: u32,
    pub visits: u32,
    /// The steps turns took while it was open: what leaving the Core between its units gave them.
    pub beside: u32,
    pub compute: std::time::Duration,
    /// Its visits' time apart from its units: binding its stream back.
    pub moving: std::time::Duration,
}

/// What one step did to the seat's shadow.
#[derive(Debug, Clone, PartialEq)]
pub enum StepOutcome {
    /// Optimizer steps committed. A turn that drained it early keeps the steps already committed.
    Learned { steps: NonZeroU64, loss: Option<f64> },
    /// Nothing committed (drained before a gradient step landed): the trainer may tell it again.
    Unchanged,
    /// Native code marks the shadow's effects uncertain: it must not be kept or published.
    Uncertain { steps: u64 },
    /// Longer than the seat was measured for: release it and measure again for `need` tokens.
    TooLong { need: std::num::NonZeroU32 },
    /// Not learned; the shadow is as it was.
    Refused { why: Arc<str> },
}

/// What a checkpoint made.
#[derive(Debug, Clone, PartialEq)]
pub enum GenerationOutcome {
    /// Written to `into`, with the optimizer steps the shadow had committed when it was saved.
    Saved { into: PathBuf, steps: u64 },
    Refused { why: Arc<str> },
}

/// No engine took the command: it comes back to the trainer.
pub struct Unavailable {
    pub returned: Learning,
}

/// The one way the trainer reaches the engine that serves her.
pub trait LearnPort: Send + Sync {
    /// Queue `learning` beside her turns. Its outcome arrives on the seat's stream.
    fn tell(&self, learning: Learning) -> Result<(), Unavailable>;
}

/// The node bus's one emitter for [`LEARNING_SAID`], claimed here once per process (a scheduler may
/// be spawned again; this is the stream's producer). `None` when another producer holds it.
fn said_emitter() -> Option<&'static parking_lot::Mutex<continuum_flow::dataflow::Emitter<Said>>> {
    static SAID: std::sync::OnceLock<Option<parking_lot::Mutex<continuum_flow::dataflow::Emitter<Said>>>> = std::sync::OnceLock::new();
    SAID.get_or_init(|| continuum_sage::component::node().emitter::<Said>(LEARNING_SAID).ok().map(parking_lot::Mutex::new)).as_ref()
}

/// Whether this process can say what the engine learned. A port that cannot is [`Unavailable`]
/// before it takes any command, so no outcome (above all a Released) is ever told into silence
/// (Codex on L2).
pub(crate) fn speaks() -> bool {
    said_emitter().is_some()
}

/// Say `said` on [`LEARNING_SAID`]; an emit never waits. Reached only through a port that
/// [`speaks`].
pub(crate) fn say(said: Said) {
    match said_emitter() {
        Some(emitter) => {
            emitter.lock().emit(said);
        }
        None => continuum_base::probe!(class = "learning.said.unclaimed", said = ?said, "another producer holds learning/said: what the engine learned is not said"),
    }
}
