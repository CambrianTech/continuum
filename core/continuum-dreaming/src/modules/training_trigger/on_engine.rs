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
use std::sync::Arc;

use uuid::Uuid;

use super::durable::{Counted, Generation, Position};
use super::in_place::{bucket_stem, decide, start, Decided, Decision, Pending};
use super::seat_run::{Heard, NotTold, SeatRun};
use super::{BucketKey, TrainingTriggerState};
use crate::genome::learner::example::learn_messages;
use crate::genome::learner::seat::{lease_memory_within, Authority, LeasedMemory, SeatRefusal};
use crate::inference::learning::{leased, Fit, LearnPort, Lesson, Measure, MemoryRow, Optimizer, PersonaId, Said, SeatId, SeatWork, ShadowSource};
use crate::inference::training_admission::TrainingWait;
use crate::resources::{Free, LeaseGuard, ResourceKind};
use crate::inference::learning::FreshShadow;
use continuum_kernel::system_resources::disk_reporters::ClassWriter;
mod elastic;
mod lesson_host;
mod lost;
mod reserve;
mod tenure;
mod unsigned;

use reserve::{HeldOff, Short};
use tenure::{Past, Tenure};
use unsigned::{Reading, Unsigned, Wanted};

use super::ENGINE_TRAIN;

/// Why the trainer could not take a seat's next act.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OnEngineError {
    /// The training journal refused (the durable store's own failures are text).
    #[error("the training journal: {0}")]
    Journal(String),
    /// The learner could not read the journal's example counts.
    #[error("her rows: {0}")]
    Rows(#[from] super::durable::JournalRead),
    #[error("her generations: {0}")]
    Generations(#[from] super::durable::GenerationsRefused),
    #[error("its memory was not leased: {0}")]
    Lease(SeatRefusal),
    /// Her competence could not be read, so nothing says whether another gene has it.
    #[error("her competence was not read: {0}")]
    Unsigned(#[from] crate::genome::signature::MintRefusal),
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
    /// Lessons this seat learned since it was seated. With its tenure (`tenure`) it decides when the seat
    /// yields to a bucket waiting for memory, instead of holding the device until its own bucket drains
    /// (the 5090, 2026-12-08 03:04-03:19Z: every completion Sahar's, Kimi's 36,176,000-byte optimizer
    /// waiting, while 3 of Sahar's 7 optimizer leases would have covered it).
    learned: u32,
    /// What the engine worked to seat it and for its lessons.
    tenure: Tenure,
    /// Every row the seated shadow leases (weights, optimizer, workspace): what its release frees.
    seated_rows: Vec<MemoryRow>,
    /// The weight rows the engine measured for this seat: part of the whole seat a hold for memory
    /// waits for, since seating it again leases them again.
    weights: Vec<MemoryRow>,
    /// Its elastic workspace lease's holder (`elastic`): grown and shrunk by the governor at lesson boundaries.
    lease: Arc<elastic::LessonLease>,
    /// The host rows of its workspace: leased as each lesson is told, never with the seat (`lesson_host`).
    host: Vec<MemoryRow>,
}

/// A generation the engine saved: where, how many optimizer steps it holds, and the positions it
/// commits.
struct Saved {
    into: PathBuf,
    steps: u64,
    positions: Vec<Position>,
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
    /// The buckets whose competence could not be read, and what that waits for (`unsigned`).
    unsigned: parking_lot::Mutex<HashMap<BucketKey, Unsigned>>,
    /// The pending buckets on a base this engine does not serve, as last said, with the base it
    /// served: said again only when either changes, so a node whose lessons were taken on another
    /// base says so once instead of seating nothing in silence (the M5, 2026-11-26: 1,454 examples
    /// keyed to Ornith-1.5-35B, Qwen3.6-35B served, no probe at all).
    unserved: parking_lot::Mutex<Option<(String, Vec<BucketKey>)>>,
    /// Said after each engine answer is acted on: what a stop waits on for its checkpoints.
    acted: tokio::sync::Notify,
}

impl OnEngine {
    fn seated(&self, key: &BucketKey) -> bool {
        self.seats.lock().values().any(|seat| seat.key == *key)
    }

    fn key_of(&self, seat: SeatId) -> Option<BucketKey> {
        self.seats.lock().get(&seat).map(|held| held.key.clone())
    }

    /// Say the pending buckets this engine does not serve the base of, when they or the served base
    /// changed since last said.
    fn say_unserved(&self, served: &str, elsewhere: Vec<BucketKey>) {
        let mut said = self.unserved.lock();
        if said.as_ref().is_some_and(|(base, keys)| base == served && *keys == elsewhere) {
            return;
        }
        if !elsewhere.is_empty() {
            let mut bases: Vec<&str> = elsewhere.iter().map(|key| key.base_model.as_str()).collect();
            bases.sort_unstable();
            bases.dedup();
            continuum_base::probe!(class = "training.on_engine.unserved_base", served = %served, buckets = elsewhere.len(), bases = ?bases,
                "pending lessons wait on a base this engine does not serve: nothing here learns them");
        }
        *said = Some((served.to_owned(), elsewhere));
    }
}

/// The rows a signature was minted from: each submission and how many examples it held. A new
/// submission or more examples in one makes it a different set.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowsSeen(Vec<(Uuid, u64)>);

impl RowsSeen {
    fn of(rows: &[Counted]) -> Self {
        Self(rows.iter().map(|row| (row.id, row.examples)).collect())
    }
}

/// The memory a mint was refused for want of, if that is why it was refused.
fn wanted_by(why: &crate::genome::signature::MintRefusal) -> Option<Wanted> {
    use crate::ai::embedding::EmbedUnavailable;
    use crate::genome::signature::MintRefusal;
    match why {
        MintRefusal::Unembedded { unavailable: EmbedUnavailable::Refused { pool, requested, available }, .. } => {
            Some(Wanted { kind: *pool, requested: *requested, available: *available })
        }
        MintRefusal::Unembedded { .. } | MintRefusal::EmptyCorpus | MintRefusal::Miscounted { .. } | MintRefusal::WrongDimensions { .. } => None,
    }
}

/// One lease the trainer asks the authority for: `rows` for `consumer`, as part of the whole seat
/// `whole` (every row seating it again leases), which a refusal for memory waits for.
struct Lease<'a> {
    consumer: &'a str,
    rows: &'a [MemoryRow],
    whole: &'a [MemoryRow],
}

/// A seat lease that did not lease: told a smaller fit, or failed as a lease fails.
enum Refit {
    Told,
    Failed(OnEngineError),
}

/// What a seat may lease of each kind beside its `weights`: the kind's ceiling (capacity less what
/// nothing can demote and what others hold now) less them. Never capacity: on the 5090 a lesson sized
/// within the whole card asked for 29.5 GB serving held 30.7 GB of, and waited forever (Cormac,
/// 2026-11-26). A kind the authority does not govern leaves none, and weights past a byte count leave none.
fn fit_beside(free: &Free, weights: &[MemoryRow]) -> Fit {
    let room = |kind: ResourceKind| match (free.kind(kind), leased(weights, kind)) {
        (Some(governed), Some(held)) => governed.ceiling.saturating_sub(held),
        (None, _) | (_, None) => 0,
    };
    Fit { vram: room(ResourceKind::Vram), ram: room(ResourceKind::Ram) }
}

/// What `authority` shows free now.
fn free_now(authority: &Authority) -> Free {
    Free::of(&authority.resources.board())
}

/// What a `said` reports, by kind alone (no rows or lesson text), for its probe.
fn said_kind(said: &Said) -> &'static str {
    use crate::inference::learning::{GenerationOutcome, SeatState, StepOutcome};
    match said {
        Said::Seat { state, .. } => match state {
            SeatState::AwaitsHerTurn => "awaits_her_turn",
            SeatState::Measured { .. } => "measured",
            SeatState::Loaded { .. } => "loaded",
            SeatState::Seated { .. } => "seated",
            SeatState::Refused { .. } => "seat_refused",
            SeatState::Kept { .. } => "kept",
            SeatState::Released => "released",
            SeatState::ReleaseRefused { .. } => "release_refused",
            SeatState::Quarantined { .. } => "quarantined",
            SeatState::Demoted { .. } => "demoted",
        },
        Said::Walked { .. } => "walked",
        Said::Worked { work: SeatWork::Load, .. } => "worked_load",
        Said::Worked { work: SeatWork::Seat, .. } => "worked_seat",
        Said::Worked { work: SeatWork::Checkpoint, .. } => "worked_checkpoint",
        Said::Step { outcome, .. } => match outcome {
            StepOutcome::Learned { .. } => "learned",
            StepOutcome::Unchanged => "unchanged",
            StepOutcome::Uncertain { .. } => "uncertain",
            StepOutcome::TooLong { .. } => "too_long",
            StepOutcome::Refused { .. } => "step_refused",
        },
        Said::Generation { outcome, .. } => match outcome {
            GenerationOutcome::Saved { .. } => "saved",
            GenerationOutcome::Refused { .. } => "generation_refused",
        },
    }
}

/// Why the engine refused, kept or quarantined, as it said it; empty for an answer that carries no
/// reason. A refusal said with no reason left the M5's step_refused seats unexplained (2026-11-26).
fn why_of(said: &Said) -> &str {
    use crate::inference::learning::{GenerationOutcome, SeatState, StepOutcome};
    match said {
        Said::Seat { state: SeatState::Refused { why } | SeatState::Kept { why } | SeatState::Quarantined { why } | SeatState::ReleaseRefused { why }, .. }
        | Said::Step { outcome: StepOutcome::Refused { why }, .. }
        | Said::Generation { outcome: GenerationOutcome::Refused { why }, .. } => why,
        _ => "",
    }
}

/// What a learned step or a saved generation counted: the optimizer steps, and a step's loss when
/// native code read one. Nothing for any other answer.
fn progress_of(said: &Said) -> (Option<u64>, Option<f64>) {
    use crate::inference::learning::{GenerationOutcome, StepOutcome};
    match said {
        Said::Step { outcome: StepOutcome::Learned { steps, loss }, .. } => (Some(steps.get()), *loss),
        Said::Generation { outcome: GenerationOutcome::Saved { steps, .. }, .. } => (Some(*steps), None),
        _ => (None, None),
    }
}

/// The seat a `said` is about.
fn seat_of(said: &Said) -> SeatId {
    match said {
        Said::Seat { seat, .. } | Said::Walked { seat, .. } | Said::Worked { seat, .. } | Said::Step { seat, .. } | Said::Generation { seat, .. } => *seat,
    }
}

/// PURE: where the next lesson of `rows` is, past what the journal, the newest generation
/// (`checkpointed`) and the seat's volatile `progress` hold: counted, no batch read (card d1e5675c).
fn next_lesson(rows: &[Counted], checkpointed: &HashMap<Uuid, u32>, progress: &HashMap<Uuid, u32>) -> Option<Position> {
    rows.iter().find_map(|row| {
        let learned = start(row.learned, checkpointed.get(&row.id).copied(), progress.get(&row.id).copied());
        (u64::from(learned) < row.examples).then_some(Position { submission: row.id, learned })
    })
}

/// The lesson at `position`: the one example it names, read from its own row.
async fn lesson_at(store: &super::durable::DurableStore, position: Position) -> Result<Lesson, OnEngineError> {
    let row = store.arrival_of(position.submission).await?;
    let example = usize::try_from(position.learned).ok().and_then(|index| row.examples.get(index));
    example.map(learn_messages).ok_or(OnEngineError::Unanswered("a counted lesson is not in its row"))
}

/// Tell `held` to save what it learned as a new generation in the engine train dir.
fn checkpoint(port: &dyn LearnPort, held: &mut EngineSeat) -> Result<(), OnEngineError> {
    let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
    let name = format!("{}-{}.gguf", bucket_stem(&held.key), Uuid::new_v4().simple());
    let into = train.dir().join(format!("{name}.checkpoint"));
    held.run.checkpoint(port, into, Arc::clone(&held.binding))?;
    held.names.push_back(name);
    Ok(())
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

impl TrainingTriggerState {
    /// A Said heard on the node bus, for the trainer's seats on the node engine.
    pub(crate) async fn heard_from_engine(self: &Arc<Self>, said: Said) {
        match port() {
            Some(port) => self.on_said(&port, said).await,
            None => continuum_base::probe!(class = "training.on_engine.no_port", said = ?said, "a Said arrived with no node engine installed: nothing is told for it"),
        }
    }

    /// The authority said its board changed: a release may have granted the asks of buckets held for
    /// memory (what is free is the authority's to grant, not the trainer's to read).
    pub(crate) async fn heard_free(self: &Arc<Self>, _changed: &Free) {
        if !self.on_engine.waits_for_memory() && !self.on_engine.signatures_wait_for_memory() {
            return; // nothing held: the engine is not asked what it serves
        }
        let (Some(port), Some(served)) = (port(), served_model().await) else { return };
        self.on_free(&port, &served).await;
    }

    /// Seat every bucket whose base `served_model` serves and that has a lesson waiting, through
    /// `port`. A bucket already seated learns on from what the engine says.
    pub(crate) async fn learn_on_engine(self: &Arc<Self>, port: &Arc<dyn LearnPort>, served_model: &str) -> Result<(), OnEngineError> {
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        let waiting = super::in_place::waiting_by_base(&store, served_model).await.map_err(OnEngineError::Journal)?;
        self.on_engine.say_unserved(served_model, waiting.elsewhere);
        for key in waiting.here {
            if let Err(why) = self.seat_bucket(port, &key).await {
                continuum_base::probe!(class = "training.on_engine.seat_failed", persona = %key.persona_id, reason = %why,
                    "a bucket was not seated on the engine; its examples stay pending and the next pass tries again");
            }
        }
        // every bucket's newest generation is candidate work of its own, retried until taken
        self.sweep_all(served_model).await.map_err(OnEngineError::Journal)
    }

    /// Seat bucket `key` if it is not seated and has a lesson waiting, under its gate. Its rows are
    /// read again under the gate: a re-key that moved them after the pass listed the bucket leaves
    /// nothing here to seat (Codex on #6226), and the moved rows learn under their new key.
    pub(crate) async fn seat_bucket(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) -> Result<(), OnEngineError> {
        let waited = std::time::Instant::now();
        let _gate = self.submit_gates.acquire(key).await;
        let gate_wait_ms = waited.elapsed().as_millis() as u64; // as: a probe's milliseconds
        if self.on_engine.seated(key) || self.on_engine.holds(key, port) {
            return Ok(());
        }
        let read = std::time::Instant::now();
        let rows = self.counts_of(key).await;
        let rows_ms = read.elapsed().as_millis() as u64; // as: a probe's milliseconds
        let rows_read = rows.as_ref().ok().map(Vec::len); // none: the journal could not be read
        let seating = std::time::Instant::now();
        let seated = match rows {
            Ok(rows) if self.on_engine.still_unsigned(key, &Reading { rows: RowsSeen::of(&rows), port, free: free_now(&self.authority) }) => Ok(()),
            Ok(rows) => self.seat_on_engine(port, key, &rows).await,
            Err(why) => Err(why),
        };
        // each phase timed, so where a pass spends its time is read from one probe, never from gaps
        // between others (the 5090, card d1e5675c: 442 s between two buckets' decisions, unattributed)
        continuum_base::probe!(class = "training.on_engine.seat_bucket", persona = %key.persona_id, trait_kind = %key.trait_kind, gate_wait_ms, rows_ms, rows_read = ?rows_read,
            seat_ms = seating.elapsed().as_millis() as u64, ok = seated.is_ok(), "one bucket's seating, by phase");
        // A grant taken into this bucket's reserve is spent by its seat, or goes back: a bucket that
        // ends with nothing to learn (no rows, decide() not Learn, everything pending already in her
        // newest generation) or that failed to measure would otherwise pin it with no seat to spend it
        // (card 764701f0).
        if !self.on_engine.seated(key) {
            self.on_engine.release_reserve(key);
        }
        seated
    }

    /// Decide and measure `key`'s seat, sized for her next lesson.
    async fn seat_on_engine(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey, rows: &[Counted]) -> Result<(), OnEngineError> {
        let Some(first) = rows.first() else { return Ok(()) };
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        // her policy and name from her oldest pending row alone, one row decoded (card d1e5675c)
        let first = store.arrival_of(first.id).await?;
        let free = free_now(&self.authority);
        let signature = match self.signature_of(key, rows).await {
            Ok(signature) => {
                self.on_engine.signed(key);
                signature
            }
            Err(OnEngineError::Unsigned(why)) => {
                let wanted = wanted_by(&why);
                continuum_base::probe!(class = "training.on_engine.unsigned", persona = %key.persona_id, trait_kind = %key.trait_kind, reason = %why, wanted = ?wanted,
                    "her competence could not be read, so this bucket waits and her newest gene stays as it is");
                self.hold_unsigned(key, Reading { rows: RowsSeen::of(rows), port, free }, wanted);
                return Ok(());
            }
            Err(why) => return Err(why),
        };
        let in_flight: Vec<(Uuid, crate::genome::signature::GeneSignature)> = {
            let seats = self.on_engine.seats.lock();
            super::in_place::in_flight(key, seats.iter().map(|(id, held)| (&held.key, id.0, held.signature.as_ref())))
        };
        let pending = Pending { row: &first, examples: rows.iter().map(|row| row.examples as usize).sum(), signature }; // The supported 64-bit targets can represent each u64 count.
        let Decision::Learn(Decided { policy, signature, generation }) = decide(self, key, pending, &in_flight).await.map_err(OnEngineError::Journal)? else {
            return Ok(());
        };
        // a generation whose files are gone is lost: its lessons are pending again and she seats fresh (lost.rs)
        let recounted;
        let (generation, rows) = match lost::newest(&store, key, generation).await? {
            lost::Newest::Kept(generation) => (generation, rows),
            lost::Newest::Lost => { recounted = self.counts_of(key).await?; (None, recounted.as_slice()) }
        };
        let checkpointed: HashMap<Uuid, u32> = generation.iter().flat_map(|g| g.positions.iter()).map(|p| (p.submission, p.learned)).collect();
        let Some(position) = next_lesson(rows, &checkpointed, &HashMap::new()) else {
            return Ok(()); // everything pending is already in her newest generation
        };
        let sized_for = lesson_at(&store, position).await?;
        let id = Uuid::new_v4();
        let shadow = match &generation {
            Some(generation) => ShadowSource::Generation(PathBuf::from(&generation.path)),
            None => ShadowSource::Fresh(FreshShadow {
                name: format!("{}-{}.gguf", bucket_stem(key), id.simple()),
                rank: policy.rank,
                alpha: policy.alpha,
                targets: policy.targets,
                top_layers: policy.top_layers,
                seed: id.as_u128() as u32, // a seed per shadow; the truncation keeps 32 of its random bits
            }),
        };
        let from_generation = matches!(shadow, ShadowSource::Generation(_));
        let lesson_messages = sized_for.messages.len();
        let measure = Measure { seat: SeatId(id), mind: PersonaId(key.persona_id), shadow, optimizer: Optimizer::adamw(policy.learning_rate), sized_for };
        let run = SeatRun::measure(port.as_ref(), measure)?;
        continuum_base::probe!(class = "training.on_engine.measure_told", persona = %key.persona_id, trait_kind = %key.trait_kind, seat = %id, from_generation, lesson_messages,
            "a seat was measured on the node engine; its Measured (or Refused) is what follows");
        let seat = EngineSeat {
            key: key.clone(),
            run,
            signature,
            persona_name: first.persona_name.clone(),
            binding: Arc::from(format!("{}:{}:{}", key.persona_id, key.trait_kind, key.base_model)),
            checkpointed,
            names: VecDeque::new(),
            finishing: false,
            learned: 0,
            tenure: Tenure::default(),
            seated_rows: Vec::new(),
            weights: Vec::new(),
            lease: Arc::default(),
            host: Vec::new(),
        };
        self.on_engine.seats.lock().insert(SeatId(id), seat);
        Ok(())
    }

    /// What the engine said about one of the trainer's seats: its next act, under the bucket's gate.
    pub(crate) async fn on_said(self: &Arc<Self>, port: &Arc<dyn LearnPort>, said: Said) {
        let seat = seat_of(&said);
        let Some(key) = self.on_engine.key_of(seat) else {
            return; // a seat of another trainer, or one already let go
        };
        let gate = self.submit_gates.acquire(&key).await;
        let heard = {
            let mut seats = self.on_engine.seats.lock();
            let Some(held) = seats.get_mut(&seat) else { return };
            match &said {
                Said::Walked { walked, .. } => held.tenure.walked(walked),
                Said::Worked { work, took, .. } => {
                    held.tenure.worked(*work, *took);
                }
                Said::Seat { .. } | Said::Step { .. } | Said::Generation { .. } => {}
            }
            held.run.hear(port.as_ref(), &said)
        };
        let (steps, loss) = progress_of(&said);
        continuum_base::probe!(class = "training.on_engine.said", persona = %key.persona_id, seat = %seat.0, said = ?said_kind(&said), why = why_of(&said), steps = ?steps, loss = ?loss, acted = heard.is_some(),
            "the node engine answered one of the trainer's seats");
        let Some(heard) = heard else { return };
        let saved = matches!(heard, Heard::Saved { .. });
        let ended = matches!(heard, Heard::Released | Heard::NotSeated { .. });
        let acted = self.act(port, seat, &key, heard).await;
        self.on_engine.acted.notify_waiters();
        drop(gate); // the candidate sweep and a seat again take this bucket's gate themselves
        match acted {
            Err(why) => self.act_failed(port, seat, &key, &why),
            // a generation committed now is offered as a candidate now, not a pass later
            Ok(()) if saved => {
                if let Err(why) = self.sweep_bucket(&key, &key.base_model).await {
                    continuum_base::probe!(class = "training.in_place.candidate_sweep_failed", persona = %key.persona_id, reason = %why,
                        "a committed generation's candidate could not be swept now; the next pass takes it");
                }
            }
            // let go while its hold was being armed: what was freed meanwhile woke nothing for it
            Ok(()) if ended && self.on_engine.covered(&key) => self.seat_again(port, &key).await,
            Ok(()) => {}
        }
    }

    /// The authority's board changed: seat each bucket held for memory whose ask it granted, on `port`
    /// while it serves `served_model`. Only held buckets are read; with none held this is nothing.
    pub(crate) async fn on_free(self: &Arc<Self>, port: &Arc<dyn LearnPort>, served_model: &str) {
        for key in self.on_engine.freed() {
            if key.base_model == served_model {
                self.seat_again(port, &key).await;
            }
        }
        for (seat, key) in self.on_engine.lessons_freed() {
            if key.base_model == served_model {
                self.lesson_again(port, seat, &key).await;
            }
        }
        for key in self.on_engine.woken_by(&free_now(&self.authority)) {
            if key.base_model == served_model {
                self.read_apart(port, &key);
            }
        }
    }

    /// Seat `key` again now that what it waited for is free; a failure is probed and the next wake
    /// tries again.
    async fn seat_again(self: &Arc<Self>, port: &Arc<dyn LearnPort>, key: &BucketKey) {
        if let Err(why) = self.seat_bucket(port, key).await {
            continuum_base::probe!(class = "training.on_engine.seat_failed", persona = %key.persona_id, reason = %why,
                "a bucket whose memory was freed was not seated; its examples stay pending and the next wake tries again");
        }
    }

    /// The trainer could not take its next act on `seat`: it is let go.
    fn act_failed(&self, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey, why: &OnEngineError) {
        continuum_base::probe!(class = "training.on_engine.act_failed", persona = %key.persona_id, reason = %why,
            "the trainer could not take its next act on a seat; the seat is let go and the journal keeps what is not committed");
        self.let_go(port, seat);
    }

    async fn act(self: &Arc<Self>, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey, heard: Heard) -> Result<(), OnEngineError> {
        let consumer = format!("learning:{}:{}", key.persona_id, key.trait_kind);
        if lesson_host::settles(&heard) {
            self.with_seat(seat, |held| {
                lesson_host::settle(held);
                Ok(())
            });
        }
        match heard {
            // a grant this bucket was seated on is no use to anyone until she turns, which may be never here: it goes
            // back, and her Measured leases as any first seating does (card 347f2b07)
            Heard::AwaitsHerTurn => {
                self.on_engine.release_reserve(key);
                Ok(())
            }
            Heard::LeaseWeights(rows) => {
                let weights = self.lease(port, key, Lease { consumer: &consumer, rows: &rows, whole: &rows })?;
                // the engine sizes the lesson a seat learns within what the device governs beside them
                let fit = fit_beside(&free_now(&self.authority), &rows);
                self.with_seat(seat, |held| {
                    held.weights = rows; // seating it again leases them again
                    held.run.load(port.as_ref(), weights, fit)
                });
                Ok(())
            }
            Heard::LeaseSeat { optimizer, workspace, .. } => {
                // her workspace's host rows are each lesson's, leased as it is told (`lesson_host`)
                let (workspace, host) = lesson_host::apart(&workspace);
                // The whole seat: what seating it again takes, its weights included.
                let whole = self.whole_seat(seat, &optimizer, &workspace);
                // short of memory with a tile that can shrink: measured again within what is free now, never a wait
                // for the whole seat (the M5 12-08: 8 seats sized from one picture, the last 1 GB short, waited idle)
                let leased = self.lease_or_refit(port, seat, key, Lease { consumer: &consumer, rows: &optimizer, whole: &whole })
                    .and_then(|optimizer| Ok((optimizer, self.lease_or_refit(port, seat, key, Lease { consumer: &format!("{consumer}:workspace"), rows: &workspace, whole: &whole })?)));
                let (optimizer, workspace) = match leased {
                    Ok(leased) => leased,
                    Err(Refit::Told) => return Ok(()),
                    Err(Refit::Failed(failed)) => return Err(failed),
                };
                let view = optimizer.view().map_err(OnEngineError::Coverage)?;
                self.with_seat(seat, |held| {
                    held.seated_rows = whole;
                    held.host = host;
                    held.run.seat(port.as_ref(), Box::new(view), optimizer, workspace)
                });
                self.on_engine.release_reserve(key); // every stage is leased: what is left of the reserve goes back
                Ok(())
            }
            Heard::Learned { .. } => {
                self.with_seat(seat, |held| {
                    held.learned = held.learned.saturating_add(1);
                    Ok(())
                });
                self.advance(port, seat, key).await
            }
            Heard::Seated { .. } | Heard::Again { .. } => self.advance(port, seat, key).await,
            Heard::TooLong { .. } | Heard::StepRefused { .. } => {
                self.with_seat(seat, |held| {
                    held.finishing = true;
                    Ok(())
                });
                self.advance(port, seat, key).await
            }
            Heard::Saved { into, steps, positions } => {
                let committed = self.commit(seat, key, Saved { into, steps, positions }).await;
                self.answered(seat);
                committed?;
                self.advance(port, seat, key).await
            }
            Heard::Unsaved { why, .. } => {
                // nothing advances: the next seat learns again from the newest committed generation
                continuum_base::probe!(class = "training.on_engine.unsaved", persona = %key.persona_id, reason = %why,
                    "a checkpoint was refused; the seat is let go and its lessons are learned again from the last committed generation");
                self.answered(seat);
                self.let_go(port, seat);
                Ok(())
            }
            Heard::Demoted { resident } => {
                continuum_base::probe!(class = "training.on_engine.demoted", persona = %key.persona_id, seat = %seat.0, resident,
                    "her optimizer was paged out between lessons; the seat stays seated");
                Ok(())
            }
            Heard::Uncertain => {
                continuum_base::probe!(class = "training.on_engine.uncertain", persona = %key.persona_id,
                    "a lesson's effects are uncertain: nothing it learned is kept, and the seat is let go");
                Ok(())
            }
            Heard::Quarantined { why } | Heard::Kept { why } => {
                continuum_base::probe!(class = "training.on_engine.held", persona = %key.persona_id, reason = %why,
                    "the engine holds the seat; every lease stays held until it says Released");
                Ok(())
            }
            Heard::NotSeated { .. } | Heard::Released => {
                self.on_engine.seats.lock().remove(&seat); // its guards drop here: nothing of it remains on the engine
                self.on_engine.release_reserve(key); // and what is left of its reserve
                Ok(())
            }
        }
    }

    /// The oldest checkpoint `seat` was told is answered, and committed if it was saved.
    fn answered(&self, seat: SeatId) {
        self.with_seat(seat, |held| {
            held.names.pop_front();
            Ok(())
        });
    }

    /// Tell the seat's next act: a checkpoint of what it learned, or its next lesson, or (none waiting, or
    /// finishing) its release. A seat that learned a lesson since it was seated finishes when
    /// another bucket waits for memory: learning is time-shared at lesson boundaries
    /// (IN-PROCESS-LEARNING.md, "The law"), and its lessons stay pending for its next seating.
    async fn advance(self: &Arc<Self>, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey) -> Result<(), OnEngineError> {
        let free = free_now(&self.authority);
        if let Some(held) = self.on_engine.seats.lock().get_mut(&seat) {
            held.finishing |= self.is_stopping();
            if !held.finishing && held.learned > 0 {
                // what it learned covers what a yield costs, so no lesson pays a whole seat
                if let Some(Past { learned, tenure }) = held.tenure.past() {
                    if let Some((waiting, kind, needed)) = self.on_engine.covered_waiter(key, &held.seated_rows, &free) {
                        held.finishing = true;
                        continuum_base::probe!(class = "training.on_engine.yielded", persona = %key.persona_id, trait_kind = %key.trait_kind, seat = %seat.0, learned = held.learned,
                            learning_ms = learned.as_millis() as u64, tenure_ms = tenure.as_millis() as u64, to = %waiting.persona_id, kind = ?kind, needed,
                            "past its tenure, with a waiting ask its release covers: this seat saves what it learned and lets go; its pending lessons wait for its next seating");
                    }
                }
            }
        }
        // What landed is saved before the next lesson is told: a stop finds nothing to save but the lesson in flight
        // (the M5, 12-25: the next lesson told 2 s after each, so every stop found one in flight and one lesson was
        // learned three times; its newest generation was four days old).
        if let Some(held) = self.on_engine.seats.lock().get_mut(&seat) {
            if !held.run.ready() || !held.names.is_empty() {
                return Ok(()); // its own answer brings it back here
            }
            if !held.run.progress().is_empty() {
                return checkpoint(port.as_ref(), held);
            }
        }
        // counted, never decoded: on the 5090 each lesson read and freed her whole history (card d1e5675c)
        let rows = self.counts_of(key).await?;
        let next = {
            let mut seats = self.on_engine.seats.lock();
            let Some(held) = seats.get_mut(&seat) else { return Ok(()) };
            if !held.run.ready() || held.finishing {
                None
            } else {
                next_lesson(&rows, &held.checkpointed, held.run.progress())
            }
        };
        // the one example it names, read outside the seats lock. The bucket's gate is held across
        // both (its caller takes it), so no other answer of this bucket moves the seat in between.
        let lesson = match next {
            Some(position) => {
                let store = self.durable.require().map_err(OnEngineError::Journal)?;
                Some((position, lesson_at(&store, position).await?))
            }
            None => None,
        };
        // her lesson's host memory is leased as it is told; short of it, the grant tells the lesson (`lesson_host`)
        let host = match lesson {
            Some(_) => match self.lesson_host(port, seat, key)? {
                lesson_host::Host::Held(host) => host,
                lesson_host::Host::Waits => return Ok(()),
            },
            None => None,
        };
        let mut seats = self.on_engine.seats.lock();
        let Some(held) = seats.get_mut(&seat) else { return Ok(()) };
        if !held.run.ready() {
            return Ok(());
        }
        // told to finish while the lesson was read: it finishes instead, as if told before
        if !held.finishing {
            if let Some((position, lesson)) = lesson {
                let within = elastic::at_boundary(&self.authority.resources, held, rows.len());
                let admission = {
                    let workspace = held.run.workspace_mut().ok_or(OnEngineError::Unanswered("a ready seat holds no workspace lease"))?;
                    lesson_host::hold(workspace, host);
                    workspace.view().map_err(OnEngineError::Coverage)
                };
                let told = admission.and_then(|admission| held.run.learn(port.as_ref(), position, lesson, within, Box::new(admission)).map_err(OnEngineError::from));
                if told.is_err() {
                    lesson_host::settle(held); // never told: nothing walks under it
                }
                return told.map(|_step| ());
            }
        }
        Ok(held.run.release(port.as_ref())?)
    }

    /// At save: checkpoint every ready seat that holds progress (its Saved commits it, as any other).
    /// A seat with a lesson in flight is left to it: its progress is learned again from the journal
    /// if the core stops before the next checkpoint. The count told.
    pub(crate) fn checkpoint_seats(&self) -> Result<u32, OnEngineError> {
        let Some(port) = port() else { return Ok(0) };
        let mut told = 0u32;
        for held in self.on_engine.seats.lock().values_mut() {
            // one already told answers for the same progress
            if held.run.ready() && !held.run.progress().is_empty() && held.names.is_empty() {
                checkpoint(port.as_ref(), held)?;
                told = told.saturating_add(1);
            }
        }
        Ok(told)
    }

    /// Every checkpoint told is answered, and committed if it was saved. Bounded by its caller: an engine that
    /// answers nothing leaves the generation before it, which the journal still names.
    pub(crate) async fn checkpoints_settled(&self) {
        loop {
            let acted = self.on_engine.acted.notified();
            tokio::pin!(acted);
            acted.as_mut().enable(); // before the look, so an answer between the two is not missed
            if self.on_engine.seats.lock().values().all(|held| held.names.is_empty()) {
                return;
            }
            acted.await;
        }
    }

    /// At shutdown: let every seat go. The in-process engine stops with the core; what a seat learned
    /// since its newest committed generation is learned again from the journal. The count.
    pub(crate) fn let_go_seats(&self) -> usize {
        let Some(port) = port() else { return 0 };
        let seats: Vec<SeatId> = self.on_engine.seats.lock().keys().copied().collect();
        for seat in &seats {
            self.let_go(&port, *seat);
        }
        seats.len()
    }

    /// Whether a seat on the node engine holds bucket `key`: rekey refuses to move a seated source.
    pub(crate) fn seated_on_engine(&self, key: &BucketKey) -> bool {
        self.on_engine.seated(key)
    }

    /// Commit a saved generation: its manifest, then the durable checkpoint that moves the journal's
    /// cursor to its positions.
    async fn commit(self: &Arc<Self>, seat: SeatId, key: &BucketKey, saved: Saved) -> Result<(), OnEngineError> {
        let Saved { into, steps, positions } = saved;
        let (name, binding, persona_name, signature, mut consumed) = {
            let mut seats = self.on_engine.seats.lock();
            let held = seats.get_mut(&seat).ok_or(OnEngineError::Unanswered("the seat left before its generation was committed"))?;
            let name = held.names.front().cloned().ok_or(OnEngineError::Unanswered("a Saved answers no Checkpoint told"))?;
            (name, Arc::clone(&held.binding), held.persona_name.clone(), held.signature.clone(), held.checkpointed.clone())
        };
        // the manifest records what the generation consumed (ONE-RESIDENT 9.2): each submission and how
        // many of its examples, merged over the generations before it
        for position in &positions {
            let held = consumed.entry(position.submission).or_default();
            *held = (*held).max(position.learned);
        }
        let consumed: Vec<Position> = consumed.into_iter().map(|(submission, learned)| Position { submission, learned }).collect();
        let provenance = serde_json::json!({
            "personaId": key.persona_id, "traitKind": key.trait_kind, "baseModel": key.base_model,
            "consumed": consumed, "signature": signature.as_ref().map(|sig| sig.corpus.content_hash.clone()),
        });
        let manifest = serde_json::json!({ "binding": &*binding, "steps": steps, "provenance": provenance });
        let bytes = serde_json::to_vec_pretty(&manifest).map_err(OnEngineError::Manifest)?;
        let relative = PathBuf::from(format!("{name}.checkpoint")).join("manifest.json");
        let train = ClassWriter::of(ENGINE_TRAIN).map_err(OnEngineError::TrainDir)?;
        tokio::task::spawn_blocking(move || train.publish_new(&relative, &bytes)).await.map_err(OnEngineError::Write)?.map_err(OnEngineError::TrainDir)?;
        let generation = Generation {
            name,
            path: into.to_string_lossy().into_owned(), // a path the trainer built under the continuum home
            binding: binding.to_string(),
            steps: i64::try_from(steps).map_err(|_| OnEngineError::Unanswered("a generation's step count past i64"))?,
            provenance,
            persona_name,
            signature,
        };
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        store.commit_checkpoint(key, generation, &positions).await.map_err(OnEngineError::Journal)?;
        if let Some(held) = self.on_engine.seats.lock().get_mut(&seat) {
            for position in &positions {
                let floor = held.checkpointed.entry(position.submission).or_default();
                *floor = (*floor).max(position.learned);
            }
        }
        Ok(())
    }

    /// Lease `rows` for `consumer`, carved from `key`'s reserve where it holds one. A refusal for memory
    /// asks the authority for the WHOLE seat (`whole`, every row seating it again leases) of the short
    /// kind and holds `key` until it is granted: a hold for the refused lease alone was covered by the
    /// seat's own weights freed by its release, and it was measured, loaded and refused again in a loop
    /// (the 5090, 2026-11-26: 97 Loaded, 0 Seated in four minutes); a hold that only watched what is free
    /// was never woken while serving held the device.
    fn lease(&self, port: &Arc<dyn LearnPort>, key: &BucketKey, ask: Lease<'_>) -> Result<LeasedMemory, OnEngineError> {
        let Lease { consumer, rows, whole } = ask;
        let leased_now = {
            let reserves = self.on_engine.reserves.lock();
            let reserve = reserves.get(key).map_or(&[][..], Vec::as_slice); // map_or: no reserve is an empty one
            lease_memory_within(&self.authority, reserve, consumer, rows.iter().cloned())
        };
        leased_now.map_err(|refusal| {
            if let SeatRefusal::AwaitingMemory(TrainingWait::Capacity { kind, needed, .. }) = &refusal {
                // a kind the rows do not name, or rows past a byte count, ask for the refused lease alone
                let seat = leased(whole, *kind).map_or(*needed, |seat| seat.max(*needed));
                let whole_seat = |kind, bytes| crate::inference::training_admission::ask_training_memory(&self.authority.resources, consumer, kind, bytes);
                let capacity = free_now(&self.authority).kind(*kind).map(|governed| governed.capacity);
                self.on_engine.hold_off(key, port, Short { kind: *kind, needed: seat, capacity }, whole_seat);
            }
            OnEngineError::Lease(refusal)
        })
    }

    /// [`Self::lease`], except that a seat refused for memory whose tile can still shrink is told the fit free now
    /// ([`SeatRun::refit`]) instead of holding off for the whole seat.
    fn lease_or_refit(&self, port: &Arc<dyn LearnPort>, seat: SeatId, key: &BucketKey, ask: Lease<'_>) -> Result<LeasedMemory, Refit> {
        // what leases now (its weights already leased), never the ceiling everything demotable would free: a tile sized
        // to the ceiling measured as fitting and was refused again (the M5 12-08 14:23Z: fit 26.7 GB, 5.1 GB free)
        let free = free_now(&self.authority);
        let available = |kind| free.kind(kind).map_or(0, |governed| governed.available); // a kind not governed leases nothing
        let fit = Fit { vram: available(ResourceKind::Vram), ram: available(ResourceKind::Ram) };
        let attempt = {
            let reserves = self.on_engine.reserves.lock();
            let reserve = reserves.get(key).map_or(&[][..], Vec::as_slice); // map_or: no reserve is an empty one
            lease_memory_within(&self.authority, reserve, ask.consumer, ask.rows.iter().cloned())
        };
        let Err(SeatRefusal::AwaitingMemory(_)) = attempt else { return attempt.or_else(|_| self.lease(port, key, ask).map_err(Refit::Failed)) };
        // past what is free: a smaller tile measured within it. Within it already, or one row: she seats unreserved, what
        // she takes charged and said, never a wait or a reprice loop (Joel 12-08: "Rigid is failure"; 5090: 13 reprices)
        let over = [ResourceKind::Vram, ResourceKind::Ram].into_iter().any(|kind| leased(ask.rows, kind).is_none_or(|bytes| bytes > available(kind)));
        match over.then(|| self.on_engine.seats.lock().get_mut(&seat).and_then(|held| held.run.refit(port.as_ref(), fit))).flatten() {
            Some(told) => {
                continuum_base::probe!(class = "training.on_engine.refit", persona = %key.persona_id, vram = fit.vram, ram = fit.ram,
                    "short of memory: the seat is measured again within what is free now, a smaller tile of her reply");
                told.map_err(|untold| Refit::Failed(untold.into()))?;
                Err(Refit::Told)
            }
            None => {
                continuum_base::probe!(class = "training.on_engine.unreserved", persona = %key.persona_id, vram = fit.vram, ram = fit.ram,
                    "she seats without reserving: what she takes is charged and said, the device's allocator is the bound");
                Ok(LeasedMemory { rows: Vec::new(), leases: Vec::new(), held: Vec::new() }) // no row reserved: each allocation is said as growth
            }
        }
    }

    /// `key`'s competence signature over the rows `counted`: the one minted for these same rows if there
    /// is one, otherwise minted now (every example of every pending row embedded) and kept for the next
    /// pass. The rows are read one at a time and each is dropped once its examples are framed, so the
    /// mint holds one row and her framed texts, never her history: on the 5090 a cold start read Kimi's
    /// whole bucket (784 rows, 4.67 GB of batches; 131 MB framed) to mint and hit the host memory guard
    /// at ~42 GiB (Codex, 2026-12-07).
    async fn signature_of(&self, key: &BucketKey, counted: &[Counted]) -> Result<crate::genome::signature::GeneSignature, OnEngineError> {
        let seen = RowsSeen::of(counted);
        if let Some((minted_from, signature)) = self.on_engine.signatures.lock().get(key) {
            if *minted_from == seen {
                return Ok(signature.clone());
            }
        }
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        let mut mint = super::competence::SignatureMint::begin(key.persona_id, format!("inline:{}", key.trait_kind));
        for row in counted {
            mint.add(store.arrival_of(row.id).await?.examples.iter());
        }
        let minted = mint.finish().await?;
        self.on_engine.signatures.lock().insert(key.clone(), (seen, minted.clone()));
        Ok(minted)
    }

    /// `key`'s pending rows as counting reads them: no batch decoded (card d1e5675c).
    async fn counts_of(&self, key: &BucketKey) -> Result<Vec<Counted>, OnEngineError> {
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        Ok(store.pending_counts(key).await?)
    }

    /// The whole seat `seat` asks for: the weights the engine measured for it, its `optimizer` and its
    /// `workspace`, every row seating it again leases.
    fn whole_seat(&self, seat: SeatId, optimizer: &[MemoryRow], workspace: &[MemoryRow]) -> Vec<MemoryRow> {
        let seats = self.on_engine.seats.lock();
        let weights: &[MemoryRow] = match seats.get(&seat) {
            Some(held) => &held.weights,
            None => &[], // a seat already let go has no weights left to lease again
        };
        weights.iter().chain(optimizer).chain(workspace).cloned().collect()
    }

    /// Run `act` on `seat` if the trainer still holds it; a command no engine took is probed.
    fn with_seat(&self, seat: SeatId, act: impl FnOnce(&mut EngineSeat) -> Result<(), NotTold>) {
        let mut seats = self.on_engine.seats.lock();
        let Some(held) = seats.get_mut(&seat) else { return };
        if let Err(not) = act(held) {
            continuum_base::probe!(class = "training.on_engine.not_told", persona = %held.key.persona_id, not = %not,
                "a seat command was not told; the seat keeps what it holds and the next pass or Said tries again");
        }
    }

    /// Release `seat`: its leases go only on the Released that answers.
    fn let_go(&self, port: &Arc<dyn LearnPort>, seat: SeatId) {
        self.with_seat(seat, |held| held.run.release(port.as_ref()));
    }
}

#[cfg(test)]
mod tests;
