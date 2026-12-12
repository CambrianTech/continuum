//! The driver thread: a frame loop over one context of one sequence (CONTINUUM-ENGINE 4.15). One mind is
//! on the Core at a time, with the whole window: each frame advances her generation by one step (a prefill
//! chunk or a token) until it ends, and only then is the next mind swapped in. Minds' tokens never
//! alternate, and no step decodes two minds.

use std::collections::{HashMap, HashSet};
use std::num::NonZeroUsize;
use tokio::sync::mpsc::UnboundedReceiver as Receiver;
use std::sync::Arc;
use std::time::Instant;

use continuum_persona_engine::engine::{BatchError, DecodeError, HandoffError, PersonaEngine, RetireError, StageError};
use continuum_persona_engine::persona::{Epoch, Footprint, Held, MindId, PersonaId, PersonaParts, PersonaUnit};
use continuum_persona_engine::residency::TierRefusal;
use continuum_persona_llama::{Blocks, Genes, KvHome, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, Model, Pos};
use uuid::Uuid;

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
    #[error("no mind is active after the switch")]
    NoneActive,
    #[error(transparent)]
    ContinuationLost(super::ContinuationLost),
    #[error("only her genes' identity was kept (she was resumed from disk): her prefix cannot be prefilled under them")]
    GenesNotHeld,
    #[error("her history is longer than a context position holds")]
    TooLong,
    #[error("nothing was decoded for her turn")]
    NothingDecoded,
    #[error("the caller released this turn")]
    CallerReleased,
    #[error(transparent)]
    Unroomed(#[from] residency::Unroomed),
}

impl TurnError {
    /// Whether the device failed her step: no step runs on this engine's context again.
    fn device_failed(&self) -> bool {
        match self {
            Self::Decode(DecodeError::Tier(refusal)) | Self::Batch(BatchError::Tier(refusal)) | Self::Tier(refusal) => refusal.device_failed(),
            _ => false,
        }
    }

    /// Whether residency could not seat her step now: she is rescheduled, never refused.
    fn unroomed(&self) -> bool {
        matches!(self, Self::Unroomed(_))
    }

    /// Whether the pool had no cells for her step: nothing was applied, and a mind that gives room lets it run.
    fn no_room(&self) -> bool {
        match self {
            Self::Decode(DecodeError::Tier(refusal)) | Self::Batch(BatchError::Tier(refusal)) | Self::Tier(refusal) => {
                matches!(refusal.native, continuum_persona_engine::residency::Native::NoRoom)
            }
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
    #[error("the persona scheduler's context was refused: {0}")]
    Context(String),
    #[error("the persona scheduler's batch size is zero")]
    ZeroBatch,
    #[error("{streams} streams of a {window}-token window overflow a context")]
    WindowTimesStreams { window: u32, streams: u32 },
    #[error("the pool refused a mind's window as her storage: {0}")]
    MindRows(llama::PoolRowsRefused),
    #[error("no home for minds' KV and preserved state: {0}")]
    Home(#[from] preserve::StoreError),
    #[error("the lane has no algorithm named {name}", name = .0.name)]
    Lane(continuum_sage::decide::Unknown),
    #[error("residency has no algorithm named {name}", name = .0.name)]
    Residency(continuum_sage::decide::Unknown),
}

/// One mind this scheduler serves: the unit that travels (CONTINUUM-ENGINE 4.17). Her blocks are her
/// own part, so wherever her unit is (active, parked, preserved) her blocks are with her.
type Mind = PersonaUnit<Blocks, History, Basis, in_work::InWork, Tenure>;

/// Her parts, as the active mind's record is changed in place.
type Parts = PersonaParts<Blocks, History, Basis, in_work::InWork, Tenure>;

/// How long she stays: a resident is parked between turns and preserved at a stop; a one-off (no
/// persona) is dropped, blocks and all, when her turn ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tenure {
    Resident,
    OneOff,
}

mod ending;
mod history;
mod lane;
mod learning;
mod lesson_stream;
mod in_work;
mod basis;
mod divergence;
use basis::Basis;
mod prefix;
mod on_board;
mod prefill_rate;
mod resume;
mod intake;
mod step;
mod batch_step;
mod facts;
mod switch;
mod turn;
mod residents;
mod residency;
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
fn reuse_for(her: &Mind, prompt: &[i32], basis: &Basis) -> reuse::Decision {
    her.parts().tokens.reuse(&her.parts().genome, prompt, basis)
}

fn resident(her: &Mind) -> bool {
    her.parts().decode == Tenure::Resident
}

/// The driver's state: the model, the one engine over the one context, and every mind not active.
struct Driver<'c, 'm> {
    model: &'m Model,
    /// Token capacity, including every row carried by one mind.
    batch: NonZeroUsize,
    /// Distinct sequences allowed by the compute reserve and the token capacity.
    step_minds: NonZeroUsize,
    /// How many minds are resident at once, each a sequence of the pool (the context's `n_seq_max`, the launch's roster).
    minds: usize,
    /// The most one mind holds, her window (the applied `n_ctx_seq`): a prompt it cannot fit is refused at the door.
    capacity: admission::Capacity,
    engine: PersonaEngine<Mind, UnifiedTier<'c, 'm>>,
    parked: HashMap<PersonaId, Mind>,
    /// Admitted anonymous turns that still own their native blocks, across all transfer states.
    live_one_offs: HashSet<PersonaId>,
    /// Where decoded tokens and answer ends go (4.16); the engine thread never does text work.
    emit: Outbox<emit::Out>,
    /// Where each GPU step's span and each finished turn's row go; measured and written off this
    /// thread.
    record: Outbox<record::Fact>,
    /// The probe-log write failures counted at the last settle: a stop reports those since.
    log_failures: continuum_base::probe_writes::Reading,
    /// Answers opened by this engine, numbering each.
    answers: u64,
    /// Where the stop preserves minds and the start resumes them (`None`: this node has no home to
    /// write them to, and its minds are dropped at a stop, said once at start).
    store: Option<preserve::Preserved>,
    /// This core's own live directory (`live/<instance>`, held under its lease while it runs): what lasts only as long
    /// as this process, its seats' optimizer blocks, lives here, so a stop that never releases them (a kill, a
    /// panic) leaves nothing the next core does not reclaim with the instance (Cormac on #6334, 6fd550ebdc: a
    /// `<persona>.<seat>.opt` in the preserved home was named by no reclaim owner).
    live: std::path::PathBuf,
    /// The model this engine serves: preserved minds resume only on it.
    model_id: String,
    /// Which mind's generation runs next, once the Core is free: the SAGE lane (driver/lane.rs).
    lane: lane::Lanes,
    /// What the trainer told, worked between her turns.
    learning: learning::Learning,
    /// The shape and rate every mind's shadow grows with (driver/in_work.rs); `None`: minds serve without learning.
    in_work: Option<Arc<crate::inference::learning::InWorkPolicy>>,
    /// What the Core holds, on the resource board (driver/on_board.rs).
    on_board: on_board::CoreHeld,
    /// The stop has suspended every mind: no new turn is taken.
    stopping: bool,
    /// Every resident hosted here, between her turns too (driver/residents.rs).
    hosted: residents::Hosted,
    /// Who is resident in the pool's cells (driver/residency.rs).
    residency: residency::Pool,
}

/// The root resume: every mind the last stop published, held Warm (in RAM, bound when scheduled),
/// each verified first (her model through the manifest, her token history's length and checksum
/// here, her owner, epoch and memory layout in the fork). A mind that does not verify is named and
/// left on disk; she starts cold.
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
    let mut parked = HashMap::new();
    for mind in minds {
        let id = PersonaId(mind.persona);
        let epoch = Epoch(mind.epoch);
        match preserved.restore(tier, &mind) {
            Ok(preserve::Restored { blocks, held, checkpoints }) => {
                continuum_base::probe!(class = "persona.engine.resumed", persona = %mind.persona, tokens = held.len() as u64, in_place = mind.kv.is_some(), marked = mind.answered.is_some(), basis = %mind.basis, checkpoints = checkpoints.len() as u64,
                    "a mind came back from her preserved files, under the genes her blocks were computed with");
                // a mind resumed from disk keeps her genes and their files, never the adapters themselves
                let genome = Basis::resumed(mind.basis, mind.genes).applied(basis::Holder::Resident(mind.persona)); let mut tokens = History::from(held).with_checkpoints(checkpoints, &genome);
                if let Err(past) = tokens.ending_with(mind.answered.clone().map(|answer| (answer.request, answer.end))) {
                    continuum_base::probe!(class = "persona.engine.mark_refused", persona = %mind.persona, why = %past, "her preserved mark names tokens she did not come back with: her next act is sent whole");
                }
                let parts = Parts { blocks, tokens, genome, learning: in_work::InWork::resumed(mind.shadow), decode: Tenure::Resident };
                parked.insert(id, Mind::new(id, epoch, parts));
            }
            Err(refused) => {
                log.warn(&format!("preserved mind {} did not verify and starts cold: {refused}", mind.persona));
                continuum_base::probe!(class = "persona.engine.resume_refused", persona = %mind.persona, why = %refused, "a preserved mind did not verify; she starts cold");
            }
        }
    }
    parked
}

/// What the driver thread starts with: the incarnation it serves as, where it publishes what the engine
/// is, and its one queue.
pub(super) struct Start {
    pub(super) incarnation: Incarnation,
    pub(super) state: tokio::sync::watch::Sender<EngineState>,
    pub(super) requests: Receiver<Submission>,
    /// The queue, held weakly, that the residents' need registry wakes.
    pub(super) wake: tokio::sync::mpsc::WeakUnboundedSender<Submission>,
    pub(super) emit: StageInput<emit::Out>,
    pub(super) record: StageInput<record::Fact>,
    /// The runtime its stages run on, which a driver with nothing to advance awaits their space on.
    pub(super) stages_on: tokio::runtime::Handle,
}

/// Run until every handle is dropped.
pub(super) fn run(model: &Model, config: &SchedulerConfig, start: Start) {
    let log = runtime::logger("persona-scheduler");
    let Start { incarnation, state, mut requests, wake, emit, record, stages_on } = start;
    // However this thread ends (its last handle dropped, an early return, or a panic unwinding it),
    // a Starting or Ready it leaves becomes Stopped: serving never grants turns to a gone engine.
    let _stops = StopsOnExit { state: &state, incarnation };
    let refuse = |refused: &StartError| {
        log.error(&refused.to_string());
        state.send_replace(EngineState::Refused { incarnation, reason: refused.to_string().into() });
    };
    // A start refused: every submission is answered with why (a suspend finds nothing to preserve).
    let mut refuse_all = |why: String| {
        while let Some(submission) = requests.blocking_recv() {
            match submission {
                Submission::Turn(req) => {
                    tell(&req.turn.response_tx, TokenEvent::Error(why.clone()));
                }
                Submission::Learning(job) => job.refuse(&why),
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
            refuse_all(refused.to_string());
            return;
        }
    };
    let residency = match residency::Pool::new(continuum_sage::decide::cases::residency::LAST_BACK) {
        Ok(residency) => residency,
        Err(unknown) => {
            let refused = StartError::Residency(unknown);
            refuse(&refused);
            refuse_all(refused.to_string());
            return;
        }
    };
    let mut ctx = match context(model, config) {
        Ok(ctx) => ctx,
        Err(refused) => {
            refuse(&refused);
            refuse_all(refused.to_string());
            return;
        }
    };
    let tokens = usize::try_from(ctx.n_batch()).ok().and_then(NonZeroUsize::new);
    let streams = usize::try_from(config.streams.get()).ok().and_then(NonZeroUsize::new);
    let Some((batch, streams)) = tokens.zip(streams) else {
        refuse(&StartError::ZeroBatch);
        refuse_all(StartError::ZeroBatch.to_string());
        return;
    };
    let geometry = EngineGeometry::applied(incarnation, &mut ctx, config);
    let capacity = admission::Capacity::new(geometry.n_ctx_seq as usize);
    // The root resume (CONTINUUM-ENGINE 4.16): the minds the last stop preserved come back Warm, in
    // RAM, and bind when they are next scheduled. A mind that does not verify stays on disk, named.
    // Each mind's KV is a block over her own mapped file in this node's home. With no home, or no
    // instance in it, the engine refuses to start: never the fork's row-copy memory (a 3 ms CPU copy
    // per switch on the 35B) and never minds that a stop cannot preserve.
    let (mut store, instance) = match preserve::Preserved::at_home().and_then(|store| store.live_kv().map(|kv| (store, kv))) {
        Ok(found) => found,
        Err(why) => {
            let refused = StartError::Home(why);
            refuse(&refused);
            refuse_all(refused.to_string());
            return;
        }
    };
    let mut lane = lane;
    lane.resume(store.dir(), &config.model);
    let live = instance.dir().to_path_buf();
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped { instance });
    let parked = resume(&mut tier, &mut store, &config.model, &log);
    crate::inference::applied_basis::begin(&parked.keys().map(|id| id.0).collect::<Vec<_>>()); // the minds not resumed hold no blocks now
    log.info(&format!("persona scheduler ready: {geometry:?} (one mind decodes at a time; {} minds resumed)", parked.len()));
    state.send_replace(EngineState::Ready(geometry));
    let mut driver = Driver {
        model,
        batch,
        step_minds: batch.min(streams),
        minds: config.minds.get() as usize, // u32 to usize: lossless on every target this runs on
        capacity,
        engine: PersonaEngine::new(tier),
        parked,
        live_one_offs: HashSet::new(),
        emit: Outbox::new(emit),
        record: Outbox::new(record),
        log_failures: continuum_base::probe_writes::Reading::now(),
        answers: 0,
        store: Some(store),
        live,
        model_id: config.model.clone(),
        stopping: false,
        learning: learning::Learning::default(),
        in_work: config.in_work.clone().map(Arc::new),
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
        residency,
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
        // Learning between generations: with no turn, or when the lane owed the background class a step at its last
        // choice and no generation is running. A running generation is never stepped around.
        if !holding && driver.learning.waiting() && (turns.is_empty() || (driver.lane.learning_owed() && driver.generating(&turns).is_none())) {
            driver.learn_next(&mut || requests.is_empty(), !turns.is_empty());
            continue;
        }
        // every turn blocked on the pool as it stands: nothing she could step changes it, so the thread parks for the next
        // submission like an idle core, loud, never spinning (a pool smaller than one mind's need is the defect named)
        let room = driver.room();
        let stalled = !turns.is_empty() && turns.iter().all(|turn| turn.blocked == Some(room));
        if stalled {
            continuum_base::probe!(class = "persona.engine.stalled", turns = turns.len() as u64, "every turn waits on a pool nothing running will change");
        }
        if holding || turns.is_empty() || stalled {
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
            match woke {
                Some(Some(submission)) => {
                    if let Some(stop) = driver.take(submission, &mut turns) {
                        driver.acknowledge(stop, &stages_on);
                    }
                }
                // Every handle dropped: every admitted turn ends and its caller is told.
                Some(None) => return driver.close(&mut turns, &stages_on),
                None => {} // the stages took what waited
            }
            continue;
        }
        while let Ok(submission) = requests.try_recv() {
            if let Some(stop) = driver.take(submission, &mut turns) {
                driver.acknowledge(stop, &stages_on);
            }
        }
        let Some(index) = driver.pick(&turns) else { continue };
        if driver.minds > 1 {
            // every bound mind mid-generation decodes in one step; a prefilling active mind's chunk leads it
            let outcomes = match turns[index].phase {
                Phase::Decoding { .. } => {
                    let members = driver.bound_decoding(&turns);
                    (members.len() > 1).then(|| driver.decode_batch(&mut turns, &members))
                }
                Phase::Prefilling { pos } if driver.engine.active() == Some(turns[index].id) && driver.bound_decoding(&turns).iter().any(|&at| at != index) => {
                    Some(driver.prefill_beside(&mut turns, index, pos))
                }
                Phase::Prefilling { .. } | Phase::Waiting => None,
            };
            if let Some(outcomes) = outcomes {
                // a member's end removes her turn: highest index first, so the others' indices hold
                let mut ended: Vec<(usize, Ending)> = Vec::new();
                let mut failed = None;
                // the pool had no cells for the step: residency makes room for it from minds it did not carry, and every
                // member's step is asked again
                let carried: Vec<PersonaId> = outcomes.iter().map(|&(at, _)| turns[at].id).collect();
                let room = outcomes.iter().any(|(_, outcome)| outcome.as_ref().is_err_and(TurnError::no_room))
                    && driver.step_rows().and_then(|rows| driver.make_room(turns[index].id, rows, &carried)).is_ok();
                for (at, outcome) in outcomes {
                    match outcome {
                        Ok(Advanced::Continues) => {
                            crate::inference::llama_server::engine_step(turns[at].req.request);
                        }
                        Ok(Advanced::Done { tokens_generated, end, held }) => ended.push((at, Ending::Answered { tokens_generated, end, held })),
                        Err(refused) if refused.device_failed() => failed = Some(refused.to_string()),
                        Err(refused) if room && refused.no_room() => {}
                        Err(refused) if refused.unroomed() || refused.no_room() => driver.reschedule(&mut turns[at], &refused),
                        Err(refused) => {
                            log.warn(&format!("turn refused: {refused}"));
                            ended.push((at, Ending::Refused(refused)));
                        }
                    }
                }
                ended.sort_by(|a, b| b.0.cmp(&a.0));
                for (at, ending) in ended {
                    driver.end(turns.remove(at), ending);
                }
                if let Some(reason) = failed {
                    log.error(&format!("the device failed a batch step: this engine ends: {reason}"));
                    continuum_base::probe!(class = "persona.engine.device_failed", incarnation = ?incarnation, turns = turns.len() as u64,
                        refusal = %reason, "the device failed a batch compute: every turn ends and serving recreates the engine");
                    state.send_replace(EngineState::Faulted { incarnation, reason: reason.into() });
                    return driver.close(&mut turns, &stages_on);
                }
                continue;
            }
        }
        let ending = match driver.step(&mut turns[index]) {
            Ok(Advanced::Continues) => {
                crate::inference::llama_server::engine_step(turns[index].req.request); // completed progress the act deadline reads
                continue;
            }
            Ok(Advanced::Done { tokens_generated, end, held }) => Ending::Answered { tokens_generated, end, held },
            Err(refused) if refused.unroomed() => {
                driver.reschedule(&mut turns[index], &refused);
                continue;
            }
            Err(refused) if refused.no_room() => match driver.step_rows().and_then(|rows| driver.make_room(turns[index].id, rows, &[turns[index].id])) {
                // her step is asked again with the cells others' oldest rows held
                Ok(()) => continue,
                Err(unroomed) => {
                    driver.reschedule(&mut turns[index], &unroomed);
                    continue;
                }
            },
            Err(refused) if refused.device_failed() => {
                // The device refuses every later step on this context: end this incarnation, with why, rather
                // than refuse each turn after it. Serving recreates the engine and resumes every mind from what
                // her checkpoints kept (`InProcessEngine::serve`).
                log.error(&format!("the device failed: this engine ends: {refused}"));
                continuum_base::probe!(class = "persona.engine.device_failed", incarnation = ?incarnation, turns = turns.len() as u64,
                    refusal = %refused, "the device failed a compute: every turn ends and serving recreates the engine");
                state.send_replace(EngineState::Faulted { incarnation, reason: refused.to_string().into() });
                driver.end(turns.remove(index), Ending::Refused(refused));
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

/// The Core's one context: one pool of `window * streams` cells, and every resident mind a sequence of it attending
/// to her own cells through her row list (card f3f7b030). A mind takes only the cells she uses, so `minds` of them
/// are resident in the cells `streams` whole windows hold, and taking turns moves nothing. The fork refuses the
/// context on a backend whose row-list attention probe fails, never a mask over every mind's cells.
fn context<'m>(model: &'m Model, config: &SchedulerConfig) -> Result<llama::Context<'m>, StartError> {
    let streams = config.streams.get();
    let n_ctx = config.n_ctx.checked_mul(streams).ok_or(StartError::WindowTimesStreams { window: config.n_ctx, streams })?;
    let mut context = model
        .new_context(ContextParams {
            n_ctx,
            n_batch: config.n_batch,
            n_ubatch: config.n_ubatch,
            n_seq_max: config.minds.get(),
            kv: llama::KvLayout::Pool { step: config.streams },
            // Required by the copy-out every switch runs: the fork refuses to move a mind out of a
            // transposed V cache (live on the M5: "backend status 3: transposed_v", 191 refused
            // deliberations, build 4aefe5131a, 2026-11-18 22:26Z). Flash attention keeps V
            // untransposed; a backend without it refuses this context by name (`Refused`).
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
    // A mind's storage holds her window, never the pool's width (the M5, 2026-12-10: at the pool's width each
    // mind's file mapped 3,091 MiB where her stream's mapped 787). The node's one memory budget sets this per
    // mind from her measured need once it owns it (speed path S4); until then every mind's is her window.
    // The minds one step carries are the pool's streams, said at creation (`KvLayout::Pool { step }`), so its first
    // reserve and the rows' retake below are taken at that width. Said only after creation, the compute was reserved
    // for every sequence of the roster: 12,416,887,008 bytes of Metal compute on the M5 (08:05:35Z) and, for Qwen4 at
    // a 1,048,576-cell pool, a 78,803,302,016-byte creation the device refused (2026-12-11 21:23:29Z).
    llama::PersonaBlocks::set_pool_rows(&mut context, config.n_ctx).map_err(StartError::MindRows)?;
    Ok(context)
}

/// A gene set's identity: sorted `id:scale`, comma-joined; empty is the base model.
/// Tell a turn's caller `event`. A caller that hung up has gone, and the probe says so.
fn tell(caller: &tokio::sync::mpsc::UnboundedSender<TokenEvent>, event: TokenEvent) {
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
