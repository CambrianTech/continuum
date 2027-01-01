//! The in-process scheduler for our minds (CONTINUUM-ENGINE 4.14): one libllama context driven by
//! the persona engine, ONE mind decoding at a time. It replaces the continuous-batching scheduler
//! that advanced N sequences per decode (4 at once = 2 tok/s each; one at a time = the full rate).
//!
//! Each persona keeps her blocks between turns, so a turn prefills only the tokens her blocks do not
//! hold ([`continuum_persona_engine::turn::plan`]); the old scheduler dropped every sequence when its
//! turn ended and re-prefilled the whole prompt next time. A switch is the engine's native bind (her
//! blocks stay in RAM as she left them), never a serialize to disk.
//!
//! - [`Scheduler::enqueue`] sends a [`GenerationRequest`] to the driver thread;
//! - the driver serves turns one after another: switches to her (stage, settle, handoff, release the
//!   previous mind to the RAM tier), prefills her new tail, decodes until EOG / a stop sequence /
//!   max_tokens, and streams [`TokenEvent`]s back;
//! - genes apply when she is bound, for her decodes only, so her history is never decoded under
//!   another gene set; the gene set is part of her basis, so a turn under another set starts her over.
//!
//! Not yet: overlapping the next mind's copy-in with the active decode (the tier's moves are
//! synchronous today), and paging cold minds out of RAM.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::disallowed_methods)] // her swap and follow path: no guess compiles (Joel 12-09)

mod driver;
/// Where a lane's decisions are captured, passed in by the engine's owner.
pub mod lane_capture;
mod emit;
mod gene;
pub(crate) use gene::genes_signature;
pub use gene::{Artifact, Gene, WornGene};
mod held_view;
mod preserve;
/// Cold stream KV retirement (card c80f527e): relief's holder for superseded top-level `.kv` files in the
/// persona-blocks store directory. Public because boot wires it into `disk_relief::hold`, and its world trait is
/// what that wiring answers against.
pub mod cold_kv;
mod record;
pub use record::Progress;
mod reuse;
mod geometry;
mod admission;
mod busy;
pub use busy::{Doing, Work, ENGINE_WORK};
pub(crate) use admission::Capacity;
mod transition;
mod handoff;
pub use handoff::LastEnginePanicked;
pub use projection::Unprojected;
mod turn_stream;
pub use turn_stream::TurnStream;
pub mod lesson; // public for the S5 replay: a lesson rendered as learning renders it (continuum-capture examples/shared_prefix.rs)
pub(crate) use driver::{LearningJob, LearningLesson, LearningMeasuring};

pub use geometry::{EngineGeometry, EngineState, Incarnation, Requested, ENGINE_STATE};

pub use continuum_types::ai::types::RequestId;


use std::sync::Arc;

use llama::{KvCacheType, Model};
use uuid::Uuid;

/// Token event streamed from the scheduler to the requester.
#[derive(Debug)]
pub enum TokenEvent {
    /// One generated token, by id: its text is decoded once for the whole answer by whoever reads
    /// the stream, never piece by piece (a character split across tokens stays whole).
    Token(i32),
    /// Generation finished cleanly (EOG / max_tokens / stop sequence), with what the Core measured of it.
    Done(TurnFacts),
    /// Refused at the door: her prompt and the reply she asked for do not fit one stream. Her caller
    /// refits to `capacity`; resending the same request cannot succeed.
    Exceeded(Exceeded),
    /// The act followed a generation of hers the engine no longer holds her stream through: nothing was
    /// prefilled; her caller sends her whole prompt once.
    ContinuationLost(ContinuationLost),
    /// Generation failed: a refused move, a decode error.
    Error(crate::ai::inference_error::InferenceError),
}

/// A turn too large for one stream, as its caller refits: her prompt's exact count and what one
/// stream holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exceeded {
    pub prompt_tokens: usize,
    pub capacity: usize,
}

/// What the Core measured of a turn it answered: her caller reports these, never estimates them
/// (2026-11-21: the response said `input_tokens: 0` and no timing, so cognition priced her prompt from
/// an estimate and saw no reuse while the Core had counted both).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnFacts {
    /// Her prompt's tokens, counted exactly.
    pub prompt_tokens: usize,
    /// Of those, how many her held state already covered (no prefill).
    pub reused_tokens: usize,
    /// Tokens she wrote.
    pub generated: usize,
    /// The tokens her stream holds as the turn ends: her prompt and every one of hers the engine decoded (a
    /// sampled end-of-generation, or a token cut at her cap, is never decoded). What a continuation of this
    /// generation appends after.
    pub held: usize,
    pub prefill: std::time::Duration,
    pub decode: std::time::Duration,
    /// From submission to her last token.
    pub elapsed: std::time::Duration,
    /// Why the Core ended it.
    pub end: TurnEnd,
}

/// Why the Core ended a turn it answered: the Core saw it happen, so nothing downstream infers it
/// from counts (2026-11-21: the provider compared `tokens >= max_tokens` to guess a cut).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnEnd {
    /// The model ended her generation.
    Finished,
    /// Her answer became one exact cycle repeated past everything she wrote before it: the Core
    /// stopped decoding it (`persona_scheduler/emit/repeats.rs`, `Repeats::runaway`). No call of it
    /// runs, and it is its own end ([`GenerationEnd::Repeated`]): never a limit, so her allowance
    /// does not grow for it and she is told her answer looped.
    Repeating,
    /// A stop sequence ended it, or her caller stopped reading.
    Stopped,
    /// She wrote the `max_tokens` she asked for.
    AtCap,
    /// The Core's context is full: everything she wrote is kept, and her next view collapses oldest
    /// first to fit.
    CapacityReached,
}

impl TurnEnd {
    /// The end as a call's fate reads it: a limit cut her, or she finished.
    pub fn generation_end(self) -> continuum_tool_protocol::GenerationEnd {
        match self {
            Self::Finished | Self::Stopped => continuum_tool_protocol::GenerationEnd::Finished,
            Self::AtCap | Self::CapacityReached => continuum_tool_protocol::GenerationEnd::OutputLimit,
            Self::Repeating => continuum_tool_protocol::GenerationEnd::Repeated,
        }
    }
}

impl TurnFacts {
    /// Her turn's token counts as a response reports them.
    pub fn usage(&self) -> continuum_types::ai::types::UsageMetrics {
        continuum_types::ai::types::UsageMetrics {
            input_tokens: wire_count(self.prompt_tokens),
            output_tokens: wire_count(self.generated),
            total_tokens: wire_count(self.prompt_tokens.saturating_add(self.generated)),
            estimated_cost: None,
        }
    }

    /// Her turn's phases as a response reports them: what was reused, what was prefilled and how
    /// fast, what was decoded and how fast.
    pub fn timing(&self) -> continuum_types::ai::types::GenerationTiming {
        let prefilled = self.prompt_tokens.saturating_sub(self.reused_tokens);
        continuum_types::ai::types::GenerationTiming {
            cached_tokens: wire_count(self.reused_tokens),
            prefill_tokens: wire_count(prefilled),
            prefill_ms: self.prefill.as_secs_f64() * 1000.0,
            prefill_tokens_per_second: rate(prefilled, self.prefill),
            decode_tokens: wire_count(self.generated),
            decode_ms: self.decode.as_secs_f64() * 1000.0,
            decode_tokens_per_second: rate(self.generated, self.decode),
        }
    }
}

/// A token count as the response's `u32` fields carry it; a count past `u32` is past every context,
/// so the clamp never changes a real count.
fn wire_count(tokens: usize) -> u32 {
    tokens.min(u32::MAX as usize) as u32
}

/// Tokens per second over a phase; a phase that processed no tokens took no rate.
fn rate(tokens: usize, took: std::time::Duration) -> f64 {
    if tokens == 0 || took.is_zero() {
        return 0.0;
    }
    tokens as f64 / took.as_secs_f64()
}

pub use held_view::{ContinuationLost, HeldViews, PromptPart, WholeText};

/// A turn's prompt as token ids and where her view ends in them, computed by the submitter on its
/// own thread (each act runs on its own), so many acts tokenize at once and the engine thread never
/// does (CONTINUUM-ENGINE 4.16). The view's end is where the tokens of her view's text stop
/// agreeing with the prompt's (a token can straddle the edge); an end that leaves nothing after it
/// marks nothing.
pub fn prepare(model: &Model, prompt: &str, view: Option<&str>) -> Result<(Vec<i32>, Option<usize>), String> {
    // special=true so chat-template markers tokenize as the model's own special tokens
    let started = std::time::Instant::now();
    // Her view held inside her prompt (a slice of it from its start, by construction: the same render
    // with its generation prompt stripped) is tokenized once with the rest after it: the split is where
    // the template's generation prompt begins, a special token, so the halves tokenize as the whole does.
    // Tokenizing her whole prompt and then her whole view again, to find where they agree, cost nearly
    // twice (the M5, 2026-11-26: 1,974 ms prompt and 1,691 ms view over 39 acts, 505 + 509 ms at 230k).
    let held = view.filter(|view| view.as_ptr() == prompt.as_ptr() && view.len() <= prompt.len());
    let (tokens, view_end) = match held {
        Some(view) => {
            // `view` is a slice of `prompt` at its start, so the split lands on a char boundary: a refusal is this
            // function's defect, said as one
            let Some(after) = prompt.get(view.len()..) else { return Err(format!("her view does not split her prompt at {} bytes", view.len())) };
            let mut tokens = model.tokenize(view, true, true)?;
            let end = tokens.len();
            tokens.extend(model.tokenize(after, false, true)?);
            (tokens, Some(end))
        }
        None => {
            let tokens = model.tokenize(prompt, true, true)?;
            let view_end = view.and_then(|view| model.tokenize(view, true, true).ok()).map(|view| reuse::common_prefix(&view, &tokens));
            (tokens, view_end)
        }
    };
    let view_end = view_end.filter(|end| *end > 0 && *end < tokens.len());
    let prompt_tokenized = started.elapsed();
    // Where an act's submit time goes (inference.submit.render has its renders): her whole prompt
    // tokenized, then her view tokenized again to find where it ends.
    continuum_base::probe!(class = "inference.submit.tokenize", prompt_tokens = tokens.len() as u64, prompt_ms = prompt_tokenized.as_millis() as u64,
        view_ms = started.elapsed().saturating_sub(prompt_tokenized).as_millis() as u64, "an act's prompt tokenized, and her view tokenized again");
    Ok((tokens, view_end))
}

/// Where her prompt is expected to stay unchanged, in tokens: the positions the engine checkpoints her at, because a
/// hybrid's recurrent state rewinds only to a checkpoint. Cognition decides them, the codec's own facts; the engine never
/// guesses them from depth alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Seams {
    /// Her settled front's end (`View::settled_front`): what her next epoch start renders again, so where a collapse or
    /// turnover rewinds her to. Without it a collapse kept byte for byte still re-prefilled her from 0 on the hybrid
    /// (the M5, 2026-12-13 19:10Z: Benchy, `Restart(Diverged)`, 0 of 83,242 reused).
    pub settled: Option<usize>,
    /// Her view's end: what her next act, within this epoch, holds unchanged.
    pub view: Option<usize>,
}

impl Seams {
    /// Seams inside a prompt of `len` tokens: a seam at its start or end marks nothing to keep.
    pub fn within(self, len: usize) -> Self {
        let inside = |at: Option<usize>| at.filter(|&at| at > 0 && at < len);
        Self { settled: inside(self.settled), view: inside(self.view) }
    }
}

/// What a caller submits to the scheduler: her prompt, and the turn it starts.
pub struct GenerationRequest<T = llama::PreparedVisual> {
    pub prompt: Prompt<T>,
    pub turn: TurnRequest,
}

/// Her prompt as token ids, tokenized by the submitter on its own thread ([`prepare`]): the engine thread never
/// tokenizes.
pub enum Prompt<T = llama::PreparedVisual> {
    Visual { head: Arc<[i32]>, seams: Seams, input: Box<visual_input::VisualInput<T>> },
    /// Her whole prompt, and its seams: where her prompt is expected to stay unchanged. The engine checkpoints her at
    /// each, so a next act that keeps a seam prefills only what follows it. One array from here on: her turn, and a
    /// capture that watches it, hold this one.
    Whole { tokens: std::sync::Arc<[i32]>, seams: Seams },
    /// Only the tail after a generation of hers: the engine appends it to her blocks while they end with that
    /// generation (`History::follows`), or refuses her turn (`TokenEvent::ContinuationLost`), never prefilling it whole.
    After { generation: continuum_types::ai::types::RequestId, tail: Vec<i32> },
}

mod projection;
mod visual_input;
pub use visual_input::Selection;
mod visual_turn;

impl Prompt {
    pub fn visual(selection: Selection, seams: Seams) -> Result<Self, llama::MediaError> {
        let (head, prepared) = selection.prepared.split_text_prefix()?;
        let rest = Selection { prepared, permits: selection.permits };
        Ok(Self::Visual { head: head.into(), seams, input: Box::new(visual_input::VisualInput::new(rest)?) })
    }
    /// The tokens this submission carries: her whole prompt, or only the tail.
    #[must_use]
    pub fn sent(&self) -> usize {
        match self {
            Self::Visual { head, input, .. } => head.len() + input.rows(),
            Self::Whole { tokens, .. } => tokens.len(),
            Self::After { tail, .. } => tail.len(),
        }
    }
}

/// The turn a prompt starts: everything the engine carries for it once her prompt is admitted.
pub struct TurnRequest {
    pub max_tokens: usize,
    /// Her turn's sampler, built on her own thread by the render that produced her prompt
    /// (`LlamaCppBackend::turn_sampler`): the engine thread only samples with it.
    pub sampler: llama::TurnSampler,
    pub stop_sequences: Vec<String>,
    /// Genes for this turn, each with its handle, resolved by the backend before enqueue. Empty is
    /// the base model.
    pub active_loras: Vec<WornGene>,
    /// Tokens stream back through this.
    pub response_tx: tokio::sync::mpsc::UnboundedSender<TokenEvent>,
    /// How much her mind needs this turn: the lane ranks by it (driver/lane.rs).
    pub urgency: continuum_sage::component::Urgency,
    /// What this turn continues ([`TurnStream`]): a resident's stream, whose blocks, held view and preserved files the
    /// engine keeps and switches by pointer, or nothing (a one-off).
    pub stream: TurnStream,
    /// The submitted request's identity, carried through every transition this turn reports, so a
    /// stall says how far it got, and what her answered turn is marked by.
    pub request: RequestId,
    /// When the turn was handed to the scheduler, so the driver's admission reports how long it waited.
    pub submitted: std::time::Instant,
}

/// The context the scheduler creates: one sequence, the whole window, held by the one mind on the Core and
/// never divided to seat another; no sequence count is taken from a caller, and no
/// attention kernel either: the scheduler moves minds through per-sequence copy-out, which needs an
/// untransposed V, so its context is always flash attention ([`driver`] owns that, not its caller).
#[derive(Debug, Clone)]
pub struct SchedulerConfig {
    /// The model this engine serves, as its owner names it: preserved minds resume only on the
    /// model they ran on (CONTINUUM-ENGINE 4.16).
    pub model: String,
    /// The window, in tokens: every mind's own.
    pub n_ctx: u32,
    /// How many minds are bound at once, each on a stream of a whole window (`n_ctx * streams` cells in all).
    pub streams: std::num::NonZeroU32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    pub type_k: KvCacheType,
    pub type_v: KvCacheType,
    /// The lane algorithm's registered name (driver/lane.rs).
    pub lane_algorithm: &'static str,
    /// Where the lane's decisions are captured.
    pub lane_capture: lane_capture::LaneCapture,
    /// What every mind's shadow grows with, so her prefill learns as she serves (MIND-PARTS §8c); `None`: no learning.
    pub in_work: Option<crate::inference::learning::InWorkPolicy>,
    /// The engine's genes, each loaded once with its memory leased: a resumed mind's reload takes hers from here.
    pub(crate) genes: Arc<parking_lot::Mutex<crate::inference::backends::llamacpp::GeneTable>>,
}

/// What reaches the driver thread, in order: a turn, the stop's suspend, learning, or that residents' needs changed.
pub(super) enum Submission {
    Turn(GenerationRequest<llama::ProjectedVisual>),
    /// One coalesced wake from the node's resident-need registry: the intake drains what changed
    /// (`inference::resident_need`; driver/residents.rs).
    NeedsChanged,
    /// The KV pager's room changed (driver/arrival.rs): a thread asleep because every turn waits for room looks again.
    RoomChanged,
    /// A projector for the model this engine serves, come while it serves (driver/sight.rs).
    Eye(Box<llama::VisualProjector>),
    Suspend(tokio::sync::oneshot::Sender<Suspended>),
    /// What the trainer told (IN-PROCESS-LEARNING.md, L2): worked between her turns.
    Learning(driver::LearningJob),
}

/// What a stop can say about the records of the turns it ended. The record stage confirms it
/// processed them, in order, into the log; whether each line reached disk is the log sink's, so a
/// settle reports the sink's failed writes in its window instead of claiming them written (Codex on
/// #6208 at 162fbe5fa7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Records {
    /// Every record sent before the stop was processed into the log; `write_failures` counts the
    /// probe-log writes that failed since the previous settle (0: none reported).
    Processed { write_failures: u64 },
    /// The record stage ended before confirming them: they may be lost.
    Unconfirmed,
}

impl Default for Records {
    /// A stop that ended no turns: nothing to lose.
    fn default() -> Self {
        Self::Processed { write_failures: 0 }
    }
}

/// What a suspend preserved (CONTINUUM-ENGINE 4.16): how many minds it published, and every mind it
/// could not preserve, with why. A mind it could not preserve is held only by the live process.
#[derive(Debug, Clone, Default)]
pub struct Suspended {
    /// Whether the records of the turns this stop ended were confirmed written: telemetry, so it
    /// never changes custody, and a stop that preserved every mind says so even when it is not.
    pub records: Records,
    pub preserved: usize,
    pub retained: Vec<(Uuid, String)>,
}

/// A started engine as its holders read it, both readable while its thread is stuck.
#[derive(Clone)]
pub struct Started {
    pub(crate) progress: tokio::sync::watch::Receiver<Option<Progress>>,
    /// What its lane measured a read and a write to cost (inference/read_cost.rs).
    pub(crate) read_cost: crate::inference::read_cost::Heard,
    /// Latest answered turn window, published by the engine's record owner.
    pub(crate) answers: tokio::sync::watch::Receiver<continuum_persona_engine::protocol::EngineSnapshot>,
    /// Its lifecycle: `Ready` holds the geometry its context measured.
    pub state: continuum_sage::component::StateReader<EngineState>,
    /// What its thread is doing now (busy.rs).
    pub work: continuum_sage::component::StateReader<Work>,
}

/// Public handle. Cloneable; clones share the one driver thread and context.
#[derive(Clone)]
pub struct Scheduler {
    projection: projection::Port,
    request_tx: tokio::sync::mpsc::UnboundedSender<Submission>,
    state: continuum_sage::component::StateReader<EngineState>,
    work: continuum_sage::component::StateReader<Work>,
    snapshot: tokio::sync::watch::Receiver<continuum_persona_engine::protocol::EngineSnapshot>,
    progress: tokio::sync::watch::Receiver<Option<record::Progress>>,
    read_cost: crate::inference::read_cost::Heard,
}

/// The engines of this process in order (handoff.rs): the one a stop suspends, and the last one's thread.
static ENGINES: handoff::Handoff<Submission> = handoff::Handoff::new();

/// Every engine this process has let go of has ended, its context and model freed (handoff.rs). A test process that
/// exits before then tears native statics down under the thread still freeing them.
#[cfg(test)]
pub(crate) fn leaving_engines_ended() -> Result<(), LastEnginePanicked> {
    ENGINES.begin().after_leaving_engines()
}

/// This engine started: a stop suspends it from here (the driver says so once its store is open and its minds resumed).
fn engine_started(engine: tokio::sync::mpsc::WeakUnboundedSender<Submission>) {
    ENGINES.started(engine);
}

#[cfg(test)]
pub(in crate::inference::backends) use driver::limit_parked_room;

/// Returns once every engine this process spawned and has since let go of has left: its contexts are freed and its
/// store is released. A test that loaded a model waits here before it returns, because a process that exits while an
/// engine thread is still freeing its context ends on a bus error in the backend's own shutdown.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn engines_left() -> Result<(), LastEnginePanicked> {
    ENGINES.begin().after_leaving_engines()
}

/// What a stop's report adds about its turns' records: nothing when processed with no failed write.
fn records_note(records: Records) -> String {
    match records {
        Records::Processed { write_failures: 0 } => String::new(),
        Records::Processed { write_failures } => format!("; {write_failures} probe-log writes failed since the last stop, so some turn records may not be on disk"),
        Records::Unconfirmed => "; the records of the turns it ended were not confirmed processed".into(),
    }
}


/// The engine's part in a stop (CONTINUUM-ENGINE 4.16, Codex on 2990b44831): its root suspend,
/// through the kernel's `SettleBeforeStop`, before native contexts are released. Each mind leaves the
/// stream through the pipeline and is written; the manifest is the commit point. A mind not preserved
/// is reported held, so the stop knows ending the process loses her.
struct EngineSettle;

impl crate::runtime::extensions::SettleBeforeStop for EngineSettle {
    fn name(&self) -> &'static str {
        "persona_engine"
    }

    fn settle(&self, _turns_time: std::time::Duration) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<crate::runtime::HeldCustody>> + Send + 'static>> {
        let sender = ENGINES.suspends(); // cold: once, when the node stops
        Box::pin(async move {
            let held = |why: &str| {
                vec![crate::runtime::HeldCustody { endpoint: format!("persona_engine: {why}"), process: None, state: crate::runtime::CustodyState::Retained }]
            };
            let Some(sender) = sender else { return Vec::new() }; // no engine ever ran here: nothing held
            let (reply, suspended) = tokio::sync::oneshot::channel();
            if sender.send(Submission::Suspend(reply)).is_err() {
                return Vec::new(); // the engine already ended, and with it every mind it held
            }
            // Her suspend ends on its own event: the driver's report, or the driver ending. Never on the
            // cap, which is the turns' time: a signal's stop gives the turns none, and cutting the suspend
            // there reported every mind held and started all seven cold (the M5, 2026-12-11 03:29Z).
            match suspended.await {
                // Records are telemetry: unconfirmed ones never change custody, and the report says so.
                Ok(suspended) if suspended.retained.is_empty() => {
                    let endpoint = format!("persona_engine: {} minds preserved{}", suspended.preserved, records_note(suspended.records));
                    vec![crate::runtime::HeldCustody { endpoint, process: None, state: crate::runtime::CustodyState::Saved }]
                }
                Ok(suspended) => held(&format!("{} minds not preserved: {:?}{}", suspended.retained.len(), suspended.retained, records_note(suspended.records))),
                Err(_) => held("the engine ended before it reported its suspend"),
            }
        })
    }
}

impl Scheduler {
    /// Spawn the driver thread and its stages. It runs until the last handle is dropped and its
    /// last turn ended.
    pub fn spawn(model: Arc<Model>, config: SchedulerConfig, projector: Option<llama::VisualProjector>) -> Result<Self, SchedulerError> {
        let projection = projection::Port::default();
        let publish = Arc::clone(&projection);
        // Emit and Record run on the runtime's workers beside the driver thread: the driver hands
        // them what it decoded and what it did, and never waits on text, callers or measurement.
        if tokio::runtime::Handle::try_current().is_err() {
            return Err(SchedulerError::NoRuntime);
        }
        let incarnation = Incarnation::next();
        // Each stage's capacity is the engine's admitted window in items: one decoded token (Emit) or
        // one step (Record) per item, and a full stage holds the driver's push until it drains, so
        // nothing waiting outgrows what serving admitted (Codex, 2026-11-19: the owner supplies it).
        let window = usize::try_from(config.n_ctx).ok().and_then(std::num::NonZeroUsize::new).ok_or(SchedulerError::NoWindow)?;
        let capacity = continuum_flow::Capacity::granted(window);
        let (emit, emit_worker) = continuum_flow::spawn_stage(emit::Emit::new(Arc::clone(&model)), capacity);
        let (snapshot_tx, snapshot) = tokio::sync::watch::channel(record::Record::empty(incarnation.get()));
        let (progress_tx, progress) = tokio::sync::watch::channel(None);
        let (read_cost_tx, read_cost) = tokio::sync::watch::channel(None);
        let (record, record_worker) = continuum_flow::spawn_stage(record::Record::new(incarnation.get(), snapshot_tx, progress_tx), capacity);
        let (request_tx, request_rx) = tokio::sync::mpsc::unbounded_channel();
        // the residents' need wake holds the queue weakly: it never keeps the engine alive past its last handle
        let wake = request_tx.downgrade();
        let stop_target = request_tx.downgrade();
        let source = continuum_sage::component::Source::on(continuum_sage::component::node(), geometry::ENGINE_STATE, incarnation.key(), "persona-engine")
            .map_err(SchedulerError::StateTaken)?;
        let state_tx = continuum_sage::component::State::of(source, EngineState::Starting(incarnation));
        let state = state_tx.reader();
        let busy = busy::Busy::on(continuum_sage::component::node(), incarnation.key()).map_err(SchedulerError::StateTaken)?;
        let work = busy.reader();
        // its judge lives as long as the thread, a stuck one's included
        let overrun = continuum_sage::component::start(busy::Overrun::of(&busy, incarnation.key()), continuum_sage::component::node(),
            continuum_flow::dataflow::OwnerId(uuid::Uuid::nil()), incarnation.get());
        let runtime = tokio::runtime::Handle::current();
        // one start at a time, and after an engine that is leaving has ended: it was its store's writer (handoff.rs)
        let starting = ENGINES.begin();
        starting.after_leaving_engines().map_err(SchedulerError::LastEngine)?;
        let alive = request_tx.downgrade();
        let thread = std::thread::Builder::new()
            .name("persona-scheduler".to_string())
            .spawn(move || {
                // This thread encodes every step while the GPU waits for it: it runs above every ordinary process.
                match continuum_host::process_class::feed_the_device() {
                    Ok(()) => continuum_base::probe!(class = "persona.engine.thread_class", raised = true, "the engine thread feeds the device above ordinary work"),
                    Err(refusal) => continuum_base::probe!(class = "persona.engine.thread_class", raised = false, why = %refusal, "the engine thread runs at the ordinary class; the core's children run below it"),
                }
                driver::run(&model, &config, driver::Start { projection: publish, projector, incarnation, state: state_tx, busy, requests: request_rx, wake, stop_target, emit, record, read_cost: read_cost_tx, stages_on: runtime.clone() }); // cold: once, when the engine thread starts
                drop(overrun);
                // No stop: the stages end once their last producer is gone and they have drained, so
                // answer ends a closing driver handed to its drain owner still reach their callers.
                let (emit, record) = runtime.block_on(driver::finish(emit_worker, record_worker));
                for failure in [emit, record].into_iter().filter_map(Result::err) {
                    tracing::error!(%failure, "persona stage failed at shutdown");
                }
            })
            .map_err(|spawn| SchedulerError::Spawn(Arc::new(spawn)))?;
        starting.spawned(alive, thread);
        crate::runtime::extensions::install_settle_before_stop(Arc::new(EngineSettle));
        Ok(Self { request_tx, projection, state, work, snapshot, progress, read_cost: Arc::new(read_cost) })
    }

    /// What prepares a picture for this engine, once it has opened a projector.
    pub(crate) fn preparer(&self) -> Option<&llama::VisualPreparer> {
        self.projection.get().map(|opened| &opened.preparer)
    }

    /// Hand a serving engine the projector it started without: it opens it between two steps and publishes that it sees.
    pub(crate) fn see(&self, eye: llama::VisualProjector) -> Result<(), SchedulerError> {
        self.request_tx.send(Submission::Eye(Box::new(eye))).map_err(|_| SchedulerError::Closed)
    }

    /// Queue what the trainer told beside her turns. An engine whose thread is gone says the job
    /// refused on learning/said: the trainer hears every outcome there.
    pub(crate) fn learn(&self, job: LearningJob) {
        if let Err(tokio::sync::mpsc::error::SendError(Submission::Learning(job))) = self.request_tx.send(Submission::Learning(job)) {
            job.refuse("the engine stopped");
        }
    }

    /// The engine's published snapshot (CONTINUUM-ENGINE 4.16): its busy share and longest idle gap
    /// per window. Observational: grants commit through their owners.
    pub fn snapshot(&self) -> tokio::sync::watch::Receiver<continuum_persona_engine::protocol::EngineSnapshot> {
        self.snapshot.clone()
    }

    /// The engine's latest step that moved rows (prefill, decode or learning), updated as each one
    /// lands rather than when a turn ends: the liveness owner's evidence that this engine is working.
    pub fn progress(&self) -> tokio::sync::watch::Receiver<Option<Progress>> {
        self.progress.clone()
    }

    /// The engine as it is: starting, the geometry its context applied, or why it was refused. The
    /// one place serving reads the window, the batch and the KV layout from.
    pub fn started(&self) -> Started {
        Started { state: self.state.clone(), work: self.work.clone(), answers: self.snapshot(), progress: self.progress(), read_cost: Arc::clone(&self.read_cost) }
    }

    /// Enqueue a turn. Refused once the driver thread has exited.
    pub fn enqueue(&self, req: GenerationRequest) -> Result<(), SchedulerError> {
        projection::submit(&self.projection, &self.request_tx, req)
    }
}

/// Why the scheduler could not take a turn.
#[derive(Debug, Clone, thiserror::Error)]
pub enum SchedulerError {
    #[error("projector: {0}")]
    Projector(Unprojected),
    #[error("the persona scheduler thread could not be spawned: {0}")]
    Spawn(Arc<std::io::Error>),
    #[error("the persona scheduler has stopped")]
    Closed,
    #[error("this engine does not start: {0}")]
    LastEngine(LastEnginePanicked),
    #[error("the persona scheduler was started outside a tokio runtime, so its Emit stage has nowhere to run")]
    NoRuntime,
    #[error("the persona scheduler was given no window, so its stages have no capacity")]
    NoWindow,
    #[error("the engine state topic of this incarnation is already claimed: {0:?}")]
    StateTaken(continuum_sage::component::Taken),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    // what this catches: a call the output limit or the full context cut read as finished (a
    // truncated call run as if complete), or a finished one read as cut (a retry that re-cuts it).
    // The Core says why it ended; the call's fate follows from that, never from counting tokens.
    #[test]
    fn a_turn_the_core_cut_is_cut_and_one_that_finished_is_finished() {
        use continuum_tool_protocol::GenerationEnd;
        assert_eq!(TurnEnd::AtCap.generation_end(), GenerationEnd::OutputLimit);
        assert_eq!(TurnEnd::CapacityReached.generation_end(), GenerationEnd::OutputLimit);
        assert_eq!(TurnEnd::Repeating.generation_end(), GenerationEnd::Repeated, "a runaway repeat is its own end: no call of it runs, and it is never read as a limit");
        assert_eq!(TurnEnd::Finished.generation_end(), GenerationEnd::Finished);
        assert_eq!(TurnEnd::Stopped.generation_end(), GenerationEnd::Finished);
    }

    // what this catches: the in-process response saying `input_tokens: 0` and no timing while the
    // Core had counted her prompt and its reuse exactly (2026-11-21), so cognition priced her prompt
    // from an estimate and saw no reuse. The response carries what the Core measured.
    #[test]
    fn a_turns_response_carries_what_the_core_measured() {
        let facts = TurnFacts {
            prompt_tokens: 24_000,
            reused_tokens: 22_000,
            generated: 300,
            held: 24_300,
            prefill: Duration::from_secs(10),
            decode: Duration::from_secs(15),
            elapsed: Duration::from_secs(26),
            end: TurnEnd::Finished,
        };
        let usage = facts.usage();
        assert_eq!((usage.input_tokens, usage.output_tokens, usage.total_tokens), (24_000, 300, 24_300));
        let timing = facts.timing();
        assert_eq!((timing.cached_tokens, timing.prefill_tokens, timing.decode_tokens), (22_000, 2_000, 300));
        assert_eq!((timing.prefill_tokens_per_second, timing.decode_tokens_per_second), (200.0, 20.0));
        let all_reused = TurnFacts { reused_tokens: 24_000, prefill: Duration::ZERO, ..facts };
        assert_eq!((all_reused.timing().prefill_tokens, all_reused.timing().prefill_tokens_per_second), (0, 0.0), "nothing prefilled, no rate");
    }
}
