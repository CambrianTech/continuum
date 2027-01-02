//! The driver thread: a frame loop over one context with a stream for each bound mind, each at her whole window
//! (CONTINUUM-ENGINE 4.15; THE-LANE-ON-SAGE.md, open question 1). Each frame the lane picks the mind that leads
//! the step (a prefill chunk or a token), and every mind bound beside her mid-decode steps her own token in it
//! (driver/batch_step.rs). A mind's tokens are only ever in her own stream.

use std::collections::{HashMap, HashSet};
use tokio::sync::mpsc::UnboundedReceiver as Receiver;
use std::sync::Arc;
use std::time::Instant;

use continuum_persona_engine::engine::{BatchError, DecodeError, HandoffError, PersonaEngine, RetireError, StageError};
use continuum_persona_engine::persona::{Epoch, Footprint, Held, MindId, PersonaId, PersonaParts, PersonaUnit};
use continuum_persona_engine::residency::TierRefusal;
use continuum_persona_llama::{Blocks, Genes, KvHome, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, Model, Pos};
use uuid::Uuid;

use super::busy::{Busy, Doing};
use super::geometry::StopsOnExit;
use continuum_sage::decide::cases::lane_history::Observation;
use continuum_sage::decide::Measured;
use continuum_flow::{Outbox, StageInput};

use super::{admission, emit, preserve, record, reuse, transition, EngineGeometry, EngineState, GenerationRequest, Incarnation, Prompt, TurnRequest, SchedulerConfig, Submission, Suspended, TokenEvent};
use crate::inference::footprint_registry::{self, FootprintKey, ResourceType};
use crate::inference::kv_quant::Residency;
use crate::runtime;

/// Why a turn did not complete. The mind stays in the engine's custody either way.
#[derive(Debug, thiserror::Error)]
pub(super) enum TurnError {
    #[error(transparent)]
    Sight(#[from] continuum_persona_llama::SightError),
    /// Her sampler refused a step (a token its grammar could not accept, named by llama.cpp).
    #[error("her sampler was refused: {0}")]
    Sampler(#[from] llama::ChatRefusal),
    #[error(transparent)]
    Stage(#[from] StageError),
    #[error(transparent)]
    Handoff(#[from] HandoffError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error(transparent)]
    Tier(#[from] TierRefusal),
    #[error(transparent)]
    Retire(#[from] RetireError),
    #[error(transparent)]
    Batch(#[from] BatchError),
    #[error(transparent)]
    NoRoom(#[from] admission::NoRoom),
    #[error("no mind is active after the switch")]
    NoneActive,
    #[error(transparent)]
    ContinuationLost(super::ContinuationLost),
    #[error("her history is longer than a context position holds")]
    TooLong,
    #[error("nothing was decoded for her turn")]
    NothingDecoded,
    #[error("the caller released this turn")]
    CallerReleased,
    #[error("her restored rows are not the ones her stop sealed: that rung is lost and she re-prefills from below it")]
    RungUnverified,
}

impl TurnError {
    /// Whether the device failed her step: the Core recovers before it steps again (driver/recover.rs).
    fn device_failed(&self) -> bool {
        match self {
            Self::Decode(DecodeError::Tier(refusal)) | Self::Batch(BatchError::Tier(refusal)) | Self::Tier(refusal) => refusal.device_failed(),
            _ => false,
        }
    }
}

/// Why one mind was not preserved at a stop. She stays in the engine's custody, and the stop
/// reports her as retained.
#[derive(Debug, thiserror::Error)]
enum PreserveError {
    #[error(transparent)]
    Turn(#[from] TurnError),
    #[error(transparent)]
    Retire(#[from] HandoffError),
    #[error("she did not come back from her retirement")]
    NotReturned,
    #[error(transparent)]
    HandOver(#[from] preserve::HandOverError),
}

/// The context could not be made, so no turn can run.
#[derive(Debug, thiserror::Error)]
enum StartError {
    #[error("visual projection: {0}")]
    Projection(super::projection::Unprojected),
    #[error("the projector has no way in for a camera frame: {0}")]
    Frames(llama::MediaError),
    #[error("the persona scheduler's context was refused: {0}")]
    Context(String),
    #[error("the persona scheduler's batch size is zero")]
    ZeroBatch,
    #[error("{streams} streams of a {window}-token window overflow a context")]
    WindowTimesStreams { window: u32, streams: u32 },
    #[error("no home for minds' KV and preserved state: {0}")]
    Home(#[from] preserve::StoreError),
    #[error("the lane has no algorithm named {name}", name = .0.name)]
    Lane(continuum_sage::decide::Unknown),
}

/// One mind this scheduler serves: the unit that travels (CONTINUUM-ENGINE 4.17). Her blocks are her
/// own part, so wherever her unit is (active, parked, preserved) her blocks are with her.
type Mind = PersonaUnit<Blocks, History, Basis, (), Tenure>;

/// Her parts, as the active mind's record is changed in place.
type Parts = PersonaParts<Blocks, History, Basis, (), Tenure>;

/// How long she stays: a resident is parked between turns and preserved at a stop; an external session
/// (DRIVER-GATEWAY.md, "G2") is parked between its calls so the next one prefills only what changed, and is nothing
/// more (never preserved, hosted, learned from or given a view: evicted, or after a restart, its next call starts
/// cold); a one-off (no persona, no session) is dropped, blocks and all, when her turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tenure {
    Resident,
    External,
    OneOff,
}

impl Tenure {
    /// Whether her blocks outlive her turn: what parks her between turns and makes her prefill resumable.
    fn kept(self) -> bool {
        match self {
            Self::Resident | Self::External => true,
            Self::OneOff => false,
        }
    }

    /// Whether this is a resident's act. Everything a mind is owed (learning, a view, fairness among minds, her
    /// footprint under her name, a place in the run's account of minds) asks this, never "not a one-off".
    fn resident(self) -> bool {
        self == Self::Resident
    }
}

impl From<super::TurnStream> for Tenure {
    fn from(stream: super::TurnStream) -> Self {
        match stream {
            super::TurnStream::Resident(_) => Self::Resident,
            super::TurnStream::External(_) => Self::External,
            super::TurnStream::OneOff => Self::OneOff,
        }
    }
}

mod arrival;
mod compute_watch;
mod ending;
pub(in crate::inference::backends::persona_scheduler) mod history;
mod lane;
mod learning;
mod lesson_head;
mod lesson_stream;
mod walk;
mod in_work;
mod basis;
use basis::Basis;
mod on_board;
mod prefill_rate;
mod read_cost;
mod resume;
mod intake;
mod step;
use continuum_sage::decide::cases::lane::StepEnd;

fn step_end(step: &Result<Advanced, TurnError>) -> StepEnd {
    match step {
        Ok(Advanced::Continues) => StepEnd::Continues,
        Ok(Advanced::Done { .. }) => StepEnd::Done,
        Err(TurnError::CallerReleased) => StepEnd::Withdrawn,
        Err(_) => StepEnd::Failed,
    }
}
mod batch_step;
mod facts;
mod switch;
mod turn;
mod sight;
mod vision;
mod residents;
mod residency;
#[cfg(test)]
pub(in crate::inference::backends) use residency::limit_parked_room;
mod recover;
use turn::{Advanced, Phase, Spent, Turn};
pub(crate) use learning::{Job as LearningJob, Lesson as LearningLesson, Measuring as LearningMeasuring};

use ending::{Ending, Stop, Suspension};
pub(super) use ending::finish;
use history::{Boundary, History, Boundaries};

/// A bound mind's blocks, as the tier that holds them in the context reports them.
struct Bound<'t, 'c, 'm> {
    tier: &'t UnifiedTier<'c, 'm>,
    mind: MindId,
}

impl Footprint for Bound<'_, '_, '_> {
    fn held(&self) -> Held {
        match self.tier.state_bytes_of(self.mind) {
            Some(bytes) => Held::device(bytes),
            None => Held { host: 0, device: 0 }, // an unbound mind holds nothing in the context
        }
    }
}

/// Where `prompt` under `basis` would start for `her`.
fn reuse_for(her: &Mind, prompt: &[i32], basis: &Basis, visual: bool) -> reuse::Decision {
    her.parts().tokens.reuse(&her.parts().genome, prompt, basis, visual)
}

fn resident(her: &Mind) -> bool {
    her.parts().decode.resident()
}

/// Whether her blocks are kept past her turn (a resident's, or an external session's).
fn kept(her: &Mind) -> bool {
    her.parts().decode.kept()
}

/// The driver's state: the model, the one engine over the one context, and every mind not active.
struct Driver<'c, 'm> {
    model: &'m Model,
    /// Token capacity, including every row carried by one mind: the engine's own batch, as it reports it.
    batch: std::num::NonZeroU32,
    /// Distinct sequences allowed by the compute reserve and the token capacity.
    step_minds: std::num::NonZeroU32,
    /// How many minds are bound at once, each on a stream of her own (the context's `n_seq_max`).
    streams: usize,
    /// The most one mind holds, her window (the applied `n_ctx_seq`): a prompt it cannot fit is refused at the door.
    capacity: admission::Capacity,
    engine: PersonaEngine<Mind, UnifiedTier<'c, 'm>>,
    parked: HashMap<PersonaId, Mind>,
    /// Admitted anonymous turns that still own their native blocks, across all transfer states.
    live_one_offs: HashSet<PersonaId>,
    /// The lesson streams reading pages of the stream their turn was lived on (`driver/lesson_head.rs`).
    heads: Vec<lesson_head::Head>,
    /// Where decoded tokens and answer ends go (4.16); the engine thread never does text work.
    emit: Outbox<emit::Out>,
    /// Where each GPU step's span and each finished turn's row go; measured and written off this
    /// thread.
    record: Outbox<record::Fact>,
    /// What the KV pager is told: facts, said and never waited on. `None` when another writer holds its table.
    pager: Option<residency::PagerSayer>,
    /// The most compute said, so the step that grows it is named (driver/compute_watch.rs).
    compute: compute_watch::ComputeWatch,
    /// The arrival said to the pager and how its turn waits for room (driver/arrival.rs).
    arrival: arrival::Arrivals,
    /// The probe-log write failures counted at the last settle: a stop reports those since.
    log_failures: continuum_base::probe_writes::Reading,
    /// Answers opened by this engine, numbering each.
    answers: u64,
    /// Where the stop preserves minds and the start resumes them (`None`: this node has no home to
    /// write them to, and its minds are dropped at a stop, said once at start).
    store: Option<preserve::Preserved>,
    /// What each mind learned on this model, kept at every commit (driver/in_work/kept.rs).
    kept: in_work::kept::KeptShadows,
    /// This core's own live directory (`live/<instance>`, held under its lease while it runs): what lasts only as long
    /// as this process, its seats' optimizer blocks, lives here, so a stop that never releases them (a kill, a
    /// panic) leaves nothing the next core does not reclaim with the instance (Cormac on #6334, 6fd550ebdc: a
    /// `<persona>.<seat>.opt` in the preserved home was named by no reclaim owner).
    live: std::path::PathBuf,
    /// The model this engine serves: preserved minds resume only on it.
    model_id: String,
    /// Where the lane's measured read and write cost is said (inference/read_cost.rs).
    read_cost: crate::inference::read_cost::Said,
    /// What its streams cost, said to the record the next launch prices from (`stream_cost`).
    cost: crate::inference::stream_cost::Engine,
    /// Which mind's generation runs next, once the Core is free: the SAGE lane (driver/lane.rs).
    lane: lane::Lanes,
    /// What the trainer told, worked between her turns.
    learning: learning::Learning,
    /// Each mind's shadow this run, by her own id: one for every stream of hers (driver/in_work.rs).
    shadows: std::collections::HashMap<PersonaId, in_work::InWork>,
    /// The shape and rate every mind's shadow grows with (driver/in_work.rs); `None`: minds serve without learning.
    in_work: Option<Arc<crate::inference::learning::InWorkPolicy>>,
    /// The engine's genes, shared with serving requests (llamacpp/gene_load.rs).
    genes: Arc<parking_lot::Mutex<crate::inference::backends::llamacpp::GeneTable>>,
    /// What the Core holds, on the resource board (driver/on_board.rs).
    on_board: on_board::CoreHeld,
    /// The stop has suspended every mind: no new turn is taken.
    stopping: bool,
    /// What this engine can be shown (driver/sight.rs).
    sight: sight::Sight<'c>,
    /// Every resident hosted here, between her turns too (driver/residents.rs).
    hosted: residents::Hosted,
    /// The Core recovered from a failed step and no step has landed since (driver/recover.rs).
    recovering: bool,
}

/// The root resume: every mind the last stop published, held Warm (in RAM, bound when scheduled),
/// each verified first (her model through the manifest, her token history's length and checksum
/// here, her owner, epoch and memory layout in the fork). A mind may have several entries (one an
/// earlier core held): the latest publication is tried first, and the first that verifies is hers. An entry that
/// does not verify is named and held, so it stays on disk and in every manifest this core publishes;
/// with none verified she starts cold.
fn resume(tier: &mut UnifiedTier<'_, '_>, preserved: &mut preserve::Preserved, model: &str, log: &runtime::ModuleLogger) -> HashMap<PersonaId, Mind> {
    // The saved-state contract's verdict: anything but a matched value resumes nobody,
    // and the store probes which verdict it was (`state.load.<outcome>`). Every outcome is also
    // logged: at boot the probe sink may not be up yet (none of these probes reached the probe file
    // on the M5's first restore, 2026-11-19 04:03Z), and a restore that fails silently is the defect.
    let minds = match preserved.store.load(&continuum_saved_state::Singleton, &preserve::ServedModel { model: model.to_owned() }) {
        continuum_saved_state::Loaded::Matched(minds) => std::sync::Arc::unwrap_or_clone(minds).0,
        continuum_saved_state::Loaded::Absent => return HashMap::new(),
        other => {
            log.warn(&format!("no preserved mind resumes: the saved minds load as {}", other.describe()));
            return HashMap::new();
        }
    };
    // the last complete generation: what a mind whose next write fails keeps (preserve.rs)
    preserved.remember(&minds);
    preserve::resume_published(minds, |id, mind| {
        let epoch = Epoch(mind.epoch);
        match preserved.restore(tier, &mind) {
            Ok(preserve::Restored { blocks, held, checkpoints }) => {
                continuum_base::probe!(class = "persona.engine.resumed", persona = %mind.persona, tokens = held.len() as u64, in_place = mind.kv.is_some(), marked = mind.answered.is_some(), basis = %mind.basis, checkpoints = checkpoints.len() as u64,
                    "a mind came back from her preserved files, under the genes her blocks were computed with");
                // a mind resumed from disk keeps her genes and their files, never the adapters themselves
                let genome = Basis::resumed(mind.basis, mind.genes).applied(basis::Holder::Resident(mind.persona)); let mut tokens = History::from(held).with_checkpoints(checkpoints, &genome);
                if let Err(past) = tokens.ending_with(mind.answered.clone().map(|answer| (answer.request, answer.end))) { // cold: a restore from disk at engine start
                    continuum_base::probe!(class = "persona.engine.mark_refused", persona = %mind.persona, why = %past, "her preserved mark names tokens she did not come back with: her next act is sent whole");
                }
                let parts = Parts { blocks, tokens, genome, learning: (), decode: Tenure::Resident };
                Some(Mind::new(id, epoch, parts))
            }
            // an entry whose history is gone holds nothing of hers: it leaves the manifest at the next publish, so it is
            // not tried again at every start (the M5 2026-12-12: entries naming .tok files deleted at 14:02Z were
            // refused at each of the day's starts)
            Err(refused) if refused.names_nothing() => {
                continuum_base::probe!(class = "persona.engine.entry_retired", persona = %mind.persona, tokens = mind.tokens.count, why = %refused,
                    "a preserved entry names a history that is gone: it is retired, and another of hers, or her context, serves her");
                preserved.retire(&mind);
                None
            }
            Err(refused) => {
                log.warn(&format!("preserved mind {} did not verify; her entry is held: {refused}", mind.persona));
                continuum_base::probe!(class = "persona.engine.resume_refused", persona = %mind.persona, tokens = mind.tokens.count, why = %refused, "a preserved entry did not verify; it is held on disk and in every manifest, and another of hers, or a cold start, serves her");
                preserved.hold(mind);
                None
            }
        }
    })
}

/// What the driver thread starts with: the incarnation it serves as, where it publishes what the engine
/// is, and its one queue.
pub(super) struct Start {
    pub(super) projection: super::projection::Port,
    pub(super) projector: Option<llama::VisualProjector>,
    pub(super) incarnation: Incarnation,
    pub(super) state: continuum_sage::component::State<EngineState>,
    /// What this thread is doing, said at every change (busy.rs).
    pub(super) busy: Busy,
    pub(super) requests: Receiver<Submission>,
    /// The queue, held weakly, that the residents' need registry wakes.
    pub(super) wake: tokio::sync::mpsc::WeakUnboundedSender<Submission>,
    /// The same queue, held weakly, for the stop that suspends this engine once it has started (handoff.rs).
    pub(super) stop_target: tokio::sync::mpsc::WeakUnboundedSender<Submission>,
    pub(super) emit: StageInput<emit::Out>,
    pub(super) record: StageInput<record::Fact>,
    /// Where the lane's measured read and write cost is said.
    pub(super) read_cost: crate::inference::read_cost::Said,
    /// The runtime its stages run on, which a driver with nothing to advance awaits their space on.
    pub(super) stages_on: tokio::runtime::Handle,
}

/// Run until every handle is dropped.
pub(super) fn run(model: &Model, config: &SchedulerConfig, start: Start) {
    let log = runtime::logger("persona-scheduler");
    let Start { projection, projector, incarnation, state, mut busy, mut requests, wake, stop_target, emit, record, read_cost, stages_on } = start;
    // However this thread ends (its last handle dropped, an early return, or a panic unwinding it),
    // a Starting or Ready it leaves becomes Stopped: serving never grants turns to a gone engine.
    let _stops = StopsOnExit { state: &state, incarnation };
    let refuse = |refused: &StartError| {
        log.error(&refused.to_string()); // cold: a refused engine start
        state.replace(EngineState::Refused { incarnation, reason: refused.to_string().into() }); // cold: a refused engine start
    };
    // A start refused: every submission is answered with why (a suspend finds nothing to preserve).
    let mut refuse_all = |why: String| {
        while let Some(submission) = requests.blocking_recv() {
            match submission {
                Submission::Turn(req) => {
                    tell(&req.turn.response_tx, TokenEvent::Error(why.clone().into())); // cold: a refused engine start answers each queued turn with why
                }
                Submission::Learning(job) => job.refuse(&why),
                Submission::RoomChanged => {} // no engine reads the room
                Submission::Eye(_) => {} // the next start reads its projector from the disk
                Submission::NeedsChanged => {} // no engine to host them: the next incarnation registers and reads the latest
                Submission::Suspend(reply) => {
                    report(reply, Suspended::default());
                }
            }
        }
    };
    let lane = match lane::Lanes::new(config.lane_algorithm, &config.lane_capture) {
        Ok(lane) => lane,
        Err(unknown) => {
            let refused = StartError::Lane(unknown);
            refuse(&refused);
            refuse_all(refused.to_string()); // cold: a refused engine start
            return;
        }
    };
    let mut ctx = match context(model, config) {
        Ok(ctx) => ctx,
        Err(refused) => {
            refuse(&refused);
            refuse_all(refused.to_string()); // cold: a refused engine start
            return;
        }
    };
    let Some(batch) = std::num::NonZeroU32::new(ctx.n_batch()) else {
        refuse(&StartError::ZeroBatch);
        refuse_all(StartError::ZeroBatch.to_string()); // cold: a refused engine start
        return;
    };
    let mut sight = sight::Sight { port: projection, lane: wake.clone(), stages_on: stages_on.clone(), state: &state, incarnation, worker: None }; // cold: once, when the engine thread starts
    if let Some(eye) = projector {
        let layout = eye.row_layout(&ctx);
        if let Err(refused) = sight.open(eye, layout) {
            refuse(&refused);
            refuse_all(refused.to_string()); // cold: a refused engine start
            return;
        }
    }
    let geometry = EngineGeometry::applied(incarnation, &mut ctx, config, sight.eye());
    let capacity = admission::Capacity::new(geometry.n_ctx_seq as usize);
    // The root resume (CONTINUUM-ENGINE 4.16): the minds the last stop preserved come back Warm, in
    // RAM, and bind when they are next scheduled. A mind that does not verify stays on disk, named.
    // Each mind's KV is a block over her own mapped file in this node's home. With no home, or no
    // instance in it, the engine refuses to start: never the fork's row-copy memory (a 3 ms CPU copy
    // per switch on the 35B) and never minds that a stop cannot preserve.
    let (mut store, files) = match preserve::Preserved::at_home().and_then(|store| store.live_kv().map(|kv| (store, kv))) {
        Ok(found) => found,
        Err(why) => {
            let refused = StartError::Home(why);
            refuse(&refused);
            refuse_all(refused.to_string()); // cold: a refused engine start
            return;
        }
    };
    let mut lane = lane;
    lane.resume(store.dir(), &config.model);
    // its store is open and this engine is its writer: a stop suspends this one from here (handoff.rs)
    super::engine_started(stop_target);
    let live = files.dir().to_path_buf();
    // cold: once at engine start (card c80f527e) — relief's holder for this store's cold stream KV; hold() replaces by name, so an engine starting again re-registers beside the same directory
    let cold_kv_world = Arc::new(super::cold_kv::PersonaBlocks::at(store.dir(), &config.model, store.writer()));
    continuum_machine::disk_relief::hold(Arc::new(super::cold_kv::ColdKVRetirement::new(store.dir(), cold_kv_world)));
    // the device at this launch, before any mind binds: a relaunch that kept an earlier context alive shows as
    // `allocated` past this context's own model, context and compute
    let cost = crate::inference::stream_cost::Engine {
        geometry: crate::inference::stream_cost::Geometry { n_ubatch: geometry.n_ubatch, window: geometry.n_ctx_seq },
        holding: geometry.holding(),
        streams: geometry.n_seq_max,
    };
    match ctx.device_account() {
        Some(account) => {
            cost.reported(&config.model, account.context, account.compute);
            continuum_base::probe!(class = "persona.engine.device_account", incarnation = ?incarnation,
            working_set = account.working_set, allocated = account.allocated, model = account.model, context = account.context,
            compute = account.compute, beyond = account.allocated.saturating_sub(account.model + account.context + account.compute),
            "the device at this engine's launch: its own model, context and compute against everything the device holds");
        }
        None => continuum_base::probe!(class = "persona.engine.device_account", incarnation = ?incarnation,
            "this device says nothing of its allocations"),
    }
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(files));
    let parked = resume(&mut tier, &mut store, &config.model, &log);
    crate::inference::applied_basis::begin(&parked.keys().map(|id| id.0).collect::<Vec<_>>()); // the minds not resumed hold no blocks now
    log.info(&format!("persona scheduler ready: {geometry:?} ({} streams, bound minds decode in one step; {} minds resumed)", config.streams, parked.len()));
    state.replace(EngineState::Ready(geometry));
    let mut driver = Driver {
        model,
        batch,
        step_minds: batch.min(config.streams),
        streams: config.streams.get() as usize, // u32 to usize: lossless on every target this runs on
        capacity,
        engine: PersonaEngine::new(tier),
        parked,
        live_one_offs: HashSet::new(),
        heads: Vec::new(),
        emit: Outbox::new(emit),
        record: Outbox::new(record),
        pager: residency::sayer(&stages_on),
        compute: compute_watch::ComputeWatch::default(),
        arrival: arrival::Arrivals::watching(
            {
                let wake = wake.clone(); // cold: once, when the engine thread starts
                Box::new(move || wake.upgrade().is_some_and(|requests| requests.send(Submission::RoomChanged).is_ok()))
            },
            &stages_on,
        ),
        log_failures: continuum_base::probe_writes::Reading::now(),
        answers: 0,
        kept: in_work::kept::KeptShadows::at(store.dir(), &config.model),
        store: Some(store),
        live,
        model_id: config.model.clone(),
        read_cost,
        cost,
        stopping: false,
        learning: learning::Learning::default(),
        shadows: std::collections::HashMap::new(),
        in_work: config.in_work.clone().map(Arc::new), // cold: once, when the engine thread starts
        genes: Arc::clone(&config.genes),
        on_board: on_board::CoreHeld::new(),
        // registered once Ready: its snapshot is every resident's latest need, and a change after it wakes the queue
        hosted: residents::Hosted::register(
            crate::inference::resident_need::Residents::node(),
            residents::HorizonSayer::node(),
            Box::new(move || wake.upgrade().is_some_and(|requests| requests.send(Submission::NeedsChanged).is_ok())),
            Instant::now(),
            &lane,
        ),
        lane,
        sight,
        recovering: false,
    };
    driver.on_board.read(driver.engine.tier());
    // The frame loop (CONTINUUM-ENGINE 4.15): submissions are drained without blocking, and each
    // frame advances ONE turn by ONE step (a prefill chunk or a token): the mind whose generation is running, until
    // it ends; with the Core free, the mind the SAGE lane chooses (driver/lane.rs). What
    // it decodes goes to Emit (4.16) and the loop goes on. It blocks only when no turn is left, on
    // the queue itself: a wake, never a poll.
    let mut turns: Vec<Turn> = Vec::new();
    loop {
        driver.flush();
        // A stage full defers the producer: no step runs while what it decoded waits, so the backlog
        // stays within the stage's grant plus one step (Codex on f530b00670). With nothing to step, or
        // while deferred, the thread waits for EITHER a submission (a turn, or the stop's suspend) or
        // the stage's space: a wake on both, never a poll, and a stalled caller never blocks a stop.
        let holding = driver.holding();
        // Learning between two steps, as `walk::Beside::takes` decides: until a request arrives on a Core with no turn,
        // one unit of the lesson's walk beside turns once the lane's share has paid for it (`LaneCore::learning_owed`).
        // The walk stays open for its next visit (`walk`): nothing it did is lost.
        let waiting = match (requests.is_empty(), turns.is_empty()) {
            (false, _) => walk::Waiting::Arriving,
            (true, true) => walk::Waiting::Nobody,
            (true, false) => walk::Waiting::Turns,
        };
        if turns.is_empty() {
            driver.lane.rest(); // no turn on the Core: what runs until the next decision is nobody's cost
        }
        let takes = walk::Beside { waiting, owed: driver.lane.learning_owed() }.takes();
        if !holding && driver.learning.waiting() && takes != walk::Takes::Nothing {
            busy.begin(Doing::Learning);
            driver.learn_next(&mut || requests.is_empty(), takes == walk::Takes::OneUnit);
            continue;
        }
        if holding || turns.is_empty() || std::mem::take(&mut driver.arrival.asleep) {
            busy.begin(Doing::parked(holding, turns.is_empty()));
            let parked_at = Instant::now();
            let emit_pending = driver.emit.waiting();
            let record_pending = driver.record.waiting();
            let woke = stages_on.block_on(async {
                tokio::select! {
                    biased;
                    submission = requests.recv() => Some(submission),
                    () = driver.drain(), if holding => None,
                }
            });
            let parked_for = parked_at.elapsed();
            if parked_for > std::time::Duration::from_millis(500) {
                let wake = match &woke {
                    Some(Some(Submission::Turn(_))) => "turn",
                    Some(Some(Submission::Suspend(_))) => "suspend",
                    Some(Some(Submission::Learning(_))) => "learning",
                    Some(Some(Submission::NeedsChanged)) => "needs",
                    Some(Some(Submission::RoomChanged)) => "room",
                    Some(Some(Submission::Eye(_))) => "eye",
                    Some(None) => "closed",
                    None => "stage_space",
                };
                continuum_base::probe!(
                    class = "persona.engine.park",
                    parked_ms = super::record::whole_ms(parked_for),
                    active_turns = turns.len() as u64,
                    emit_pending = emit_pending as u64,
                    record_pending = record_pending as u64,
                    wake = wake,
                    "engine thread resumed after parking"
                );
            }
            busy.begin(Doing::Admitting);
            match woke {
                Some(Some(submission)) => {
                    if let Some(stop) = driver.take(submission, &mut turns) {
                        driver.acknowledge(stop, &stages_on);
                    }
                }
                // Every handle dropped: every admitted turn ends and its caller is told.
                Some(None) => {
                    busy.begin(Doing::Stopping);
                    return driver.close(&mut turns, &stages_on);
                }
                None => {} // the stages took what waited
            }
            continue;
        }
        while let Ok(submission) = requests.try_recv() {
            busy.begin(Doing::Admitting);
            if let Some(stop) = driver.take(submission, &mut turns) {
                driver.acknowledge(stop, &stages_on);
            }
        }
        let Some(index) = driver.pick(&turns) else {
            driver.arrival.asleep = driver.arrival.waits(); // only a turn waits, for room: the room's change wakes the queue
            continue;
        };
        driver.learning.turn_stepped();
        busy.begin(match turns[index].phase {
            Phase::Decoding { .. } => Doing::Decode,
            Phase::Prefilling { .. } | Phase::Waiting => Doing::Prefill,
        });
        if driver.streams > 1 {
            // every bound mind mid-generation decodes in one step; a prefilling active mind's chunk leads it
            let outcomes = match turns[index].phase {
                // the lane's pick leads; unbound, she is stepped (bound) below, never decoded around
                Phase::Decoding { .. } => match driver.decode_members(&turns, index) {
                    Some(members) if members.len() > 1 => Some(driver.decode_batch(&mut turns, &members)),
                    Some(_) | None => None,
                },
                Phase::Prefilling { pos } if pos < turns[index].prompt.len() && driver.engine.active() == Some(turns[index].id) && driver.bound_decoding(&turns).any(|at| at != index) => {
                    Some(driver.prefill_beside(&mut turns, index, pos))
                }
                Phase::Prefilling { .. } | Phase::Waiting => None,
            };
            if let Some(outcomes) = outcomes {
                // a member's end removes her turn: highest index first, so the others' indices hold
                let mut ended: Vec<(usize, Ending)> = Vec::new();
                let mut failed = None;
                let mut carried = Vec::new();
                for (at, outcome) in outcomes {
                    if !outcome.as_ref().is_err_and(|why| why.device_failed()) {
                        driver.lane.credit(&mut turns[at], step_end(&outcome));
                    }
                    match outcome {
                        Ok(Advanced::Continues) => {
                            driver.stepped_since_recovery();
                        }
                        Ok(Advanced::Done { tokens_generated, end, held }) => ended.push((at, Ending::Answered { tokens_generated, end, held })),
                        Err(refused) if refused.device_failed() => {
                            carried.push(at);
                            failed = Some(refused.to_string()); // cold: a device failure ends the incarnation
                        }
                        Err(refused) => {
                            log.warn(&format!("turn refused: {refused}"));
                            ended.push((at, Ending::Refused(refused)));
                        }
                    }
                }
                // the carried turns are recovered before any ended one is removed, while their indices hold
                let failed = match failed.map(|reason| (driver.recover_from_failure(&mut turns, &carried, &reason), reason)) {
                    Some((recover::Recovery::Up(why), reason)) => Some(format!("{reason}; {why}")),
                    Some((recover::Recovery::Resumed, _)) | None => None,
                };
                for at in carried {
                    driver.lane.credit(&mut turns[at], if failed.is_some() { StepEnd::Failed } else { StepEnd::Retry });
                }
                ended.sort_by(|a, b| b.0.cmp(&a.0));
                for (at, ending) in ended {
                    driver.end(turns.remove(at), ending);
                }
                if let Some(reason) = failed {
                    log.error(&format!("the device failed a batch step: this engine ends: {reason}"));
                    continuum_base::probe!(class = "persona.engine.device_failed", incarnation = ?incarnation, turns = turns.len() as u64,
                        refusal = %reason, "the device failed a batch compute: every turn ends and serving recreates the engine");
                    state.replace(EngineState::Faulted { incarnation, reason: reason.into() });
                    busy.begin(Doing::Stopping);
                    driver.preserve_after_fault(&mut turns);
                    return driver.close(&mut turns, &stages_on);
                }
                continue;
            }
        }
        // making room is part of her step: what it refuses, a failed device included, is answered where a step's is
        let advanced = match driver.make_room(&turns[index]) {
            Ok(arrival::Admit::Go) => driver.step(&mut turns[index]),
            Ok(arrival::Admit::Waits) => continue,
            Err(refused) => Err(refused),
        };
        if !advanced.as_ref().is_err_and(|why| why.device_failed()) {
            driver.lane.credit(&mut turns[index], step_end(&advanced));
        }
        let ending = match advanced {
            Ok(Advanced::Continues) => {
                driver.stepped_since_recovery();
                continue;
            }
            Ok(Advanced::Done { tokens_generated, end, held }) => Ending::Answered { tokens_generated, end, held },
            Err(refused) if refused.device_failed() && matches!(driver.recover_from_failure(&mut turns, &[index], &refused.to_string()), recover::Recovery::Resumed) => { driver.lane.credit(&mut turns[index], StepEnd::Retry); continue; } // cold: only a device failure, which ends or recovers the incarnation
            Err(refused) if refused.device_failed() => {
                driver.lane.credit(&mut turns[index], StepEnd::Failed);
                // The device refuses every later step on this context: end this incarnation, with why, rather
                // than refuse each turn after it. Serving recreates the engine and resumes every mind from what
                // her checkpoints kept (`InProcessEngine::serve`).
                log.error(&format!("the device failed: this engine ends: {refused}"));
                continuum_base::probe!(class = "persona.engine.device_failed", incarnation = ?incarnation, turns = turns.len() as u64,
                    refusal = %refused, "the device failed a compute: every turn ends and serving recreates the engine");
                state.replace(EngineState::Faulted { incarnation, reason: refused.to_string().into() }); // cold: a device failure ends the incarnation
                driver.end(turns.remove(index), Ending::Refused(refused));
                busy.begin(Doing::Stopping);
                driver.preserve_after_fault(&mut turns);
                return driver.close(&mut turns, &stages_on);
            }
            Err(refused) => {
                log.warn(&format!("turn refused: {refused}"));
                Ending::Refused(refused)
            }
        };
        driver.end(turns.remove(index), ending);
    }
}

/// The Core's one context: `streams` streams of a whole window each, and a mind bound to one reads her own storage
/// through its page tables (the fork's `llama-kv-cache-pages.cpp`): binding her rewrites a table entry, no byte of her
/// moves, and the minds bound together decode in one step. Every other mind is parked in her own storage. The fork
/// refuses the context on a backend without flash attention by name.
fn context<'m>(model: &'m Model, config: &SchedulerConfig) -> Result<llama::Context<'m>, StartError> {
    let streams = config.streams.get();
    let n_ctx = config.n_ctx.checked_mul(streams).ok_or(StartError::WindowTimesStreams { window: config.n_ctx, streams })?;
    let mut context = model
        .new_context(ContextParams {
            n_ctx,
            n_batch: config.n_batch,
            n_ubatch: config.n_ubatch,
            n_seq_max: streams,
            kv: llama::KvLayout::Streams,
            // Required: a mind's storage is her rows untransposed (the fork refuses to move a mind
            // out of a transposed V cache, "backend status 3: transposed_v", the M5 2026-11-18
            // 22:26Z), and attention reads her pages through the flash-attention kernels. A backend
            // without it refuses this context by name (`Refused`).
            flash_attn: FlashAttn::Enabled,
            // The fused Gated Delta Net graphs, the fork's defaults (llama-context.cpp:3601-3602)
            // and what llama-bench measures: Qwen3.6 is mostly GDN layers. The launch had turned
            // them off ("their fused Metal kernels threw across FFI", no receipt); with them off the
            // M5 decoded ~31-38 ms/token (8 ms of it CPU in the forward call) where llama-bench
            // with them on decodes the same GGUF and Q4_0 KV at ~20.5 ms at 15k (a990358854 vs
            // fork a58c3b4cf, 2026-11-19 01:44-01:51Z). The fork probes support and falls back
            // where a backend lacks the op (llama-context.cpp:565-566).
            type_k: config.type_k,
            type_v: config.type_v,
            embeddings: false,
            pooling_type: llama::PoolingType::None,
            expert_observer: None,
        })
        .map_err(StartError::Context)?;
    // A model on the CPU is computed on every physical core. Qwen3.5-4B on 6 cores (IntelMac, 2026-12-28): 58.6 tokens a
    // second read at 6 threads and 51.9 at the library's 4, and at 8,192 deep 35.9 and 32.6; a thread for each logical
    // core read no faster and wrote slower. Where a GPU holds the memory the CPU's share is not measured: left as it is.
    if context.runs_on_cpu().map_err(|unread| StartError::Context(unread.to_string()))? { // cold: a refused engine start
        context.set_n_threads(crate::capacity::system_profile::physical_cores());
    }
    Ok(context)
}

/// A gene set's identity: sorted `id:scale`, comma-joined; empty is the base model.
/// Tell a turn's caller `event`. A caller that hung up has gone, and the probe says so.
pub(super) fn tell(caller: &tokio::sync::mpsc::UnboundedSender<TokenEvent>, event: TokenEvent) {
    if caller.send(event).is_err() {
        continuum_base::probe!(class = "persona.engine.caller_gone", "a turn's caller hung up before its answer");
    }
}

/// Report a suspend to the stop that asked. A stop that gave up has its custody report already
/// (its cap ran out first), and the probe says this one arrived after.
fn report(stop: tokio::sync::oneshot::Sender<Suspended>, suspended: Suspended) {
    if let Err(late) = stop.send(suspended) {
        continuum_base::probe!(class = "persona.engine.suspend_unheard", preserved = late.preserved as u64, retained = late.retained.len() as u64, "a suspend finished after its stop gave up");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_persona_engine::residency::Native;

    // what this catches: a device failure read as one refused turn. ggml-metal fails every compute after one
    // command buffer fails, so the engine must end (IntelMac Radeon, 2026-12-05: 264 refused decodes in 3 min on
    // one context). Her step's refusal reaches the driver either directly or wrapped by `engine.submit`; both end
    // the engine, and no other refusal does.
    #[test]
    fn a_device_failure_ends_the_engine_however_her_step_was_refused() {
        let mind = MindId { persona: PersonaId(uuid::Uuid::nil()), epoch: Epoch(1) };
        let refusal = |native| TierRefusal { tier: "unified", mind, reason: "the engine refused her decode", native };
        let failed = || refusal(Native::DeviceFailed(llama::DecodeRefusal::ComputeFailed.to_string()));
        assert!(TurnError::Decode(DecodeError::Tier(failed())).device_failed(), "wrapped by engine.submit");
        assert!(TurnError::Tier(failed()).device_failed(), "refused by the tier directly");
        assert!(!TurnError::Tier(refusal(Native::Reported(llama::DecodeRefusal::NoRoom.to_string()))).device_failed(), "no room is not a failed device");
        assert!(!TurnError::NothingDecoded.device_failed());
    }
}
