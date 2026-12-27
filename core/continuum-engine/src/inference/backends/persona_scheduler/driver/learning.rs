//! The driver's learning (IN-PROCESS-LEARNING.md, L2): what the trainer told, worked on the engine's
//! one thread between her turns, never during one. Every outcome is said on `learning/said`; nothing
//! waits on an answer.
//!
//! A seat goes Measure (a dry run: nothing allocated) → Load (its weights, then its optimizer and
//! workspace measured) → Seat (retained under the optimizer lease) → Learn / Checkpoint → Release.
//! A lesson learns on its seat's own stream (`lesson_stream`), as a walk of units the driver keeps open between visits (`walk`): a turn waiting pauses it
//! after one unit, with what it did kept.

use std::collections::{HashMap, VecDeque};

use std::sync::Arc;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{LessonRows, Price};
use continuum_persona_engine::turn::common_prefix;
use continuum_persona_llama::LearnReply;
use continuum_sage::decide::cases::lane_core::{Learned, Prefilled, UnitsRan};
use llama::{FreshGeometry, Label, Optimizer, ReplyAdmission, Shadow, Walk as Planned};

use super::walk::{Opened, Walk, Walker};
use super::{Driver, Tenure};

use crate::inference::backends::persona_scheduler::lesson::Rendered;
use crate::inference::learning::{
    say, Fit, GenerationOutcome, Learning as Told, OptimizerStart, Said, Seat, SeatId, SeatState, SeatWork, ShadowSource, StepId, StepOutcome, TileLine,
};

/// What reaches the driver: every verb as told, except a lesson, which arrives rendered.
pub(crate) enum Job {
    /// Load, Seat, Checkpoint or Release, as the trainer told it.
    Told(Told),
    /// A lesson rendered with her template on the submitter's thread.
    Learn(Lesson),
    /// A Measure, its lesson rendered on the submitter's thread into the rows it is sized for.
    Measure(Measuring),
    /// A Measure whose lesson could not be rendered: the driver says whether that seat already holds
    /// anything (Kept) or never existed (Refused), never the port, which cannot see the seats (Codex).
    Unmeasured { seat: SeatId, why: Arc<str> },
}

/// A seat to measure, its lesson rendered into the rows its workspace is sized for.
pub(crate) struct Measuring {
    pub(crate) seat: SeatId,
    pub(crate) mind: PersonaId,
    pub(crate) shadow: ShadowSource,
    pub(crate) optimizer: Optimizer,
    pub(crate) rows: LessonRows,
}

/// One lesson for a seat, rendered, with its workspace admission view.
pub(crate) struct Lesson {
    pub(crate) seat: SeatId,
    pub(crate) step: StepId,
    pub(crate) rendered: Rendered,
    pub(crate) tile: std::num::NonZeroU32,
    pub(crate) admission: Box<dyn ReplyAdmission>,
}

impl Job {
    /// What kind of job this is, for its timing probe.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Job::Learn(_) | Job::Told(Told::Learn(_)) => "learn",
            Job::Measure(_) | Job::Unmeasured { .. } | Job::Told(Told::Measure(_)) => "measure",
            Job::Told(Told::Load { .. }) => "load",
            Job::Told(Told::Seat(_)) => "seat",
            Job::Told(Told::Checkpoint { .. }) => "checkpoint",
            Job::Told(Told::Release { .. }) => "release",
            Job::Told(Told::Demote { .. }) => "demote",
        }
    }

    /// The seat it is for.
    fn seat(&self) -> SeatId {
        match self {
            Job::Learn(Lesson { seat, .. }) | Job::Measure(Measuring { seat, .. }) | Job::Unmeasured { seat, .. } => *seat,
            Job::Told(Told::Learn(learn)) => learn.seat,
            Job::Told(Told::Measure(measure)) => measure.seat,
            Job::Told(Told::Seat(seated)) => seated.seat,
            Job::Told(Told::Load { seat, .. } | Told::Checkpoint { seat, .. } | Told::Release { seat } | Told::Demote { seat }) => *seat,
        }
    }

    /// Whether it gives the device's memory back and needs nothing of the open reply's optimizer: another seat's release or
    /// page-out.
    fn gives_back(&self) -> bool {
        matches!(self, Job::Told(Told::Release { .. } | Told::Demote { .. }))
    }

    /// Say this job refused for `why`, nothing having been done.
    pub(crate) fn refuse(self, why: &str) {
        let why: Arc<str> = Arc::from(why);
        match self {
            Job::Learn(Lesson { seat, step, .. }) => say(Said::Step { seat, step, outcome: StepOutcome::Refused { why } }),
            Job::Measure(Measuring { seat, .. }) => say(Said::Seat { seat, state: SeatState::Refused { why } }),
            Job::Unmeasured { seat, .. } => say(Said::Seat { seat, state: SeatState::Refused { why } }),
            Job::Told(Told::Learn(learn)) => say(Said::Step { seat: learn.seat, step: learn.step, outcome: StepOutcome::Refused { why } }),
            Job::Told(Told::Measure(measure)) => say(Said::Seat { seat: measure.seat, state: SeatState::Refused { why } }),
            // A seat told to load, seat or release already holds what it holds: kept, never ended.
            Job::Told(Told::Load { seat, .. }) => say(Said::Seat { seat, state: SeatState::Kept { why } }),
            Job::Told(Told::Seat(seated)) => say(Said::Seat { seat: seated.seat, state: SeatState::Kept { why } }),
            Job::Told(Told::Checkpoint { seat, .. }) => say(Said::Generation { seat, outcome: GenerationOutcome::Refused { why } }),
            Job::Told(Told::Release { seat }) | Job::Told(Told::Demote { seat }) => say(Said::Seat { seat, state: SeatState::Kept { why } }),
        }
    }
}

/// The learning the driver holds: its seats and what waits to be done.
#[derive(Default)]
pub(super) struct Learning {
    seats: HashMap<SeatId, Entry>,
    waiting: VecDeque<Job>,
    /// Seats told for a resident no turn of this hosting has come from. Her lessons bind the stream she is on
    /// (`learn_placed`), so each waits here, unmeasured and holding nothing, until her first turn is admitted.
    /// A seat's measure waits here before anything else told for that seat is worked, and `placed` puts it back at
    /// the front of `waiting`: each seat's jobs keep the order they were told. Seats of different minds may pass
    /// each other; nothing orders them.
    unplaced: Vec<Measuring>,
    /// What the job being worked has prefilled and optimized so far: taken when it ends, for the lane.
    prefilled: Option<Prefilled>,
    optimized: Option<Optimized>,
    /// The lesson whose reply is open on the Core between two of its units, worked before anything that waits.
    walk: Option<Walk>,
}

/// One visit of a lesson's walk, as its units measured it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Optimized {
    /// The visit whole: its units, and binding the lesson's stream before each.
    pub(super) took: std::time::Duration,
    /// Its units' own time.
    pub(super) compute: std::time::Duration,
    pub(super) units: u32,
    /// Rows its units decoded, the trained ones among them; the rest were decoded again to reach a tile.
    pub(super) decoded: u64,
    pub(super) trained: u64,
}

impl Learning {
    /// A slice of a lesson's context prefill ran in the job being worked.
    pub(super) fn prefilled(&mut self, slice: Prefilled) {
        self.prefilled = Some(slice);
    }

    pub(super) fn queue(&mut self, job: Job) {
        self.waiting.push_back(job);
    }

    /// How many jobs wait: the learning backlog the lane counts in the background class.
    pub(super) fn waiting_jobs(&self) -> usize {
        self.waiting.len() + usize::from(self.walk.is_some())
    }

    pub(super) fn waiting(&self) -> bool {
        self.walk.is_some() || !self.waiting.is_empty()
    }

    /// Whether learning can take the Core with the room as `room` says. A walk none of whose units fits it takes nothing up,
    /// and what waits behind it waits on, since the walk holds the context's optimizer: all but its own release, and what
    /// would make it room.
    pub(super) fn ready(&self, room: super::walk::Room) -> bool {
        self.waiting() && (self.held(room).is_none() || self.gives_back_at(room).is_some())
    }

    /// The seat of the open walk, when no unit of it fits `room` and its release is not told.
    fn held(&self, room: super::walk::Room) -> Option<SeatId> {
        self.walk.as_ref().filter(|walk| walk.waits_on(room)).map(Walk::seat).filter(|seat| !self.releases(*seat))
    }

    /// Where the first job lies that gives memory back to a walk with no room. Each seat's jobs keep the order they were told.
    fn gives_back_at(&self, room: super::walk::Room) -> Option<usize> {
        let walking = self.held(room)?;
        first_giving_back(&self.waiting, walking)
    }

    /// The optimizer's visit in the job being worked.
    pub(super) fn optimized(&mut self, visit: Optimized) {
        self.optimized = Some(visit);
    }

    /// The lane chose a turn's step: counted on the walk open beside it, when one is.
    pub(super) fn turn_stepped(&mut self) {
        if let Some(walk) = &mut self.walk {
            walk.turn_stepped();
        }
    }

    /// Memory was given back: a walk with no room asks again.
    fn freed(&mut self) {
        if let Some(walk) = &mut self.walk {
            walk.asks_again();
        }
    }

    pub(super) fn keep_walk(&mut self, walk: Walk) {
        self.walk = Some(walk);
    }

    pub(super) fn take_walk(&mut self) -> Option<Walk> {
        self.walk.take()
    }

    /// Whether a Release of `seat` waits: its open walk drains.
    pub(super) fn releases(&self, seat: SeatId) -> bool {
        self.waiting.iter().any(|job| super::walk::releases(job, seat))
    }

    /// A walk ended: its seat is among the seats again, quarantined when its end was not confirmed.
    pub(super) fn seated_again(&mut self, walker: Walker, quarantined: bool) {
        let Walker { seat, mind, optimizer, rows, shadow } = walker;
        let phase = if quarantined { Phase::Quarantined { shadow, retained: true } } else { Phase::Seated { shadow } };
        self.seats.insert(seat, Entry { mind, optimizer, rows, phase });
    }

    /// `sized` waits for her first turn: what the trainer is told of it. It holds nothing here, so nothing is to be held
    /// for it there.
    #[must_use]
    fn await_her_turn(&mut self, sized: Measuring) -> Said {
        let waits = Said::Seat { seat: sized.seat, state: SeatState::AwaitsHerTurn };
        self.unplaced.push(sized);
        waits
    }

    /// A turn of `owner`'s was admitted: the seats that waited for one are measured next, in the order they were told
    /// and ahead of everything that waits. Whatever waits for one of those seats was told after its measure, so a
    /// Release or an Unmeasured told while it waited is worked after it (Codex on #6574 fdbd0f2e71: put behind them,
    /// the measure registered a seat the trainer had already heard ended). The order is per seat, never one order
    /// over every seat: another mind's measure put back earlier now follows hers.
    pub(super) fn placed(&mut self, owner: PersonaId) {
        if self.unplaced.is_empty() {
            return;
        }
        let (hers, others): (Vec<Measuring>, Vec<Measuring>) = std::mem::take(&mut self.unplaced).into_iter().partition(|told| told.mind == owner);
        self.unplaced = others;
        for told in hers.into_iter().rev() {
            self.waiting.push_front(Job::Measure(told));
        }
    }

    /// The seat is told nothing more: one that waited for her first turn is forgotten, having held nothing.
    fn forget_unplaced(&mut self, seat: SeatId) {
        self.unplaced.retain(|told| told.seat != seat);
    }

    /// Everything still waiting, refused for `why` (the engine is stopping or closed).
    pub(super) fn refuse_waiting(&mut self, why: &str) {
        let waiting: Vec<Job> = self.waiting.drain(..).collect();
        for job in waiting {
            match job {
                // A measure for a seat that already holds something leaves it as it was.
                Job::Measure(Measuring { seat, .. }) | Job::Unmeasured { seat, .. } if self.seats.contains_key(&seat) => {
                    say(Said::Seat { seat, state: SeatState::Kept { why: why.into() } });
                }
                job => job.refuse(why),
            }
        }
        for Measuring { seat, .. } in std::mem::take(&mut self.unplaced) {
            say(Said::Seat { seat, state: SeatState::Refused { why: why.into() } });
        }
    }
}

/// One seat: whose, how it learns, how long a lesson it is sized for, and how far along it is.
/// A seat's own facts, its shadow loaded and not yet measured within a fit.
struct Unmeasured {
    mind: PersonaId,
    optimizer: Optimizer,
    rows: LessonRows,
}

struct Entry {
    mind: PersonaId,
    optimizer: Optimizer,
    rows: LessonRows,
    phase: Phase,
}

enum Phase {
    Measured { source: ShadowSource },
    Loaded { shadow: Arc<Shadow> },
    /// Her prefill rows learn into it as she serves (`learns_for`), and the tier holds it while it trains.
    Seated { shadow: Arc<Shadow> },
    /// Held until a release proves it gone: a detach, a reply's restoration or a release was not
    /// confirmed, so the shadow may still be attached and, when `retained`, holds an optimizer.
    Quarantined { shadow: Arc<Shadow>, retained: bool },
}

fn mind_of(persona: PersonaId) -> MindId {
    MindId { persona, epoch: Epoch(1) }
}

impl Driver<'_, '_> {
    /// Her shadow's optimizer block (MIND-PARTS §8c point 3): a file in this core's live directory, mapped by the block layer
    /// for the optimizer's life. A generation that saved one starts from its copy (a clone on APFS: no bytes move).
    /// `None` on a node with no home: native code allocates her optimizer state, and it lives only as long as the engine.
    fn gene_block(&self, mind: PersonaId, seat: SeatId, source: &ShadowSource) -> Result<Option<llama::OptimizerStore>, GeneBlockUnplaced> {
        if self.store.is_none() {
            return Ok(None);
        }
        let path = gene_block_path(&self.live, mind, seat);
        let gene = match source {
            ShadowSource::Fresh(_) => continuum_persona_llama::GeneBlock::fresh(&path),
            ShadowSource::Generation(dir) => {
                let saved = dir.join("optimizer.block");
                match std::fs::copy(&saved, &path) {
                    Ok(_) => continuum_persona_llama::GeneBlock::restore(&path),
                    // a generation saved before blocks carries its weights only: its optimizer starts fresh
                    Err(missing) if missing.kind() == std::io::ErrorKind::NotFound => continuum_persona_llama::GeneBlock::fresh(&path),
                    Err(failed) => return Err(GeneBlockUnplaced { saved, failed }),
                }
            }
        };
        let block: Box<dyn llama::OptimizerStorage> = Box::new(gene);
        Ok(Some(Box::new(std::sync::Mutex::new(block))))
    }

    /// Work the oldest waiting job. `go_on` says whether no new turn arrived; `turns_wait` whether turns were
    /// already waiting when the lane gave learning this slice (a lesson's context then advances one batch).
    pub(super) fn learn_next(&mut self, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) {
        // timed whole: the lane's background class counts it as service and learns a job's cost
        let started = std::time::Instant::now();
        let kind = if self.learning.walk.is_some() { Some("learn") } else { self.learning.waiting.front().map(Job::kind) };
        self.work_next(go_on, turns_wait);
        let took = started.elapsed();
        self.record.send(super::super::record::Fact::Busy { started, ended: started + took, work: crate::inference::engine_time::Work::Learn, tokens: 0, frame: self.lane.frame() });
        let optimized = self.learning.optimized.take();
        let units = |visit: Optimized| UnitsRan { took: visit.compute };
        let job = Learned { took, prefill: self.learning.prefilled.take(), optimizer: optimized.map(units) };
        self.lane.learned(job);
        // each job's engine-thread time, by kind and by what it went to: how much of a slow turn was learning
        // (Cormac, the 5090's 4c3e window: a cold 162,435-token prefill unfinished at 854 s beside 13 Loads), and
        // for the lane's share, a lesson's prefill rows done and left apart from the optimizer's step and control
        continuum_base::probe!(class = "learning.job", kind = ?kind, ms = took.as_millis() as u64, // None: no job was waiting, the pass did nothing
            waiting_jobs = self.learning.waiting.len() as u64,
            prefill_rows = ?job.prefill.map(|prefill| prefill.rows), prefill_remaining = ?job.prefill.map(|prefill| prefill.remaining),
            prefill_ms = ?job.prefill.map(|prefill| prefill.took.as_millis()), optimizer_ms = ?optimized.map(|visit| visit.took.as_millis()),
            control_ms = job.control().as_millis() as u64,
            // a walk's visit by what its units did, so a unit's fixed time separates from its time per row: the rows it
            // trained, the rows it decoded again to reach them (from the stride checkpoint), and the units' own time
            // apart from binding the lesson's stream
            units = ?optimized.map(|visit| visit.units), trained_rows = ?optimized.map(|visit| visit.trained),
            replayed_rows = ?optimized.map(|visit| visit.decoded.saturating_sub(visit.trained)), units_ms = ?optimized.map(|visit| visit.compute.as_millis()),
            "one learning job on the engine thread");
        // a job may grow the workspace or add or free a seat's buffers: the board holds what the Core holds now
        self.on_board.read(self.engine.tier());
    }

    fn work_next(&mut self, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) {
        // no unit of the open walk fits: what would make it room comes first, and then the walk is asked again
        if let Some(job) = self.learning.gives_back_at(self.arrival.room()).and_then(|at| self.learning.waiting.remove(at)) {
            self.learning.freed();
            return match job {
                Job::Told(Told::Release { seat }) => self.release(seat),
                Job::Told(Told::Demote { seat }) => self.demote(seat),
                other => self.learning.waiting.push_front(other), // `gives_back` names these two
            };
        }
        // an open walk holds the context's optimizer: its next unit comes before anything that waits
        if let Some(walk) = self.learning.take_walk() {
            return self.walk_on(walk, go_on, turns_wait);
        }
        let Some(job) = self.learning.waiting.pop_front() else { return };
        match job {
            Job::Measure(sized) => self.measure_placed(sized),
            Job::Unmeasured { seat, why } => {
                self.learning.forget_unplaced(seat);
                let state = if self.learning.seats.contains_key(&seat) { SeatState::Kept { why } } else { SeatState::Refused { why } };
                say(Said::Seat { seat, state });
            }
            told @ Job::Told(Told::Measure(_)) => told.refuse("the measure reached the engine unrendered"),
            Job::Told(Told::Load { seat, fit }) => self.worked(seat, SeatWork::Load, |driver| driver.load(seat, fit)),
            Job::Told(Told::Seat(seated)) => self.worked(seated.seat, SeatWork::Seat, |driver| driver.seat(seated)),
            Job::Told(Told::Checkpoint { seat, into, binding }) => self.worked(seat, SeatWork::Checkpoint, |driver| driver.checkpoint(seat, &into, &binding)),
            Job::Told(Told::Release { seat }) => self.release(seat),
            Job::Told(Told::Demote { seat }) => self.demote(seat),
            Job::Learn(lesson) => self.lesson(lesson, go_on, turns_wait),
            // A lesson is rendered before it is queued; one that arrives unrendered is refused.
            told @ Job::Told(Told::Learn(_)) => told.refuse("the lesson reached the engine unrendered"),
        }
    }

    /// Do one work of `seat` and say what it took, timed where it runs: the trainer weighs a seat by what the engine
    /// worked for it, and between its own two clocks lies every wait.
    fn worked(&mut self, seat: SeatId, work: SeatWork, does: impl FnOnce(&mut Self)) {
        let began = std::time::Instant::now();
        does(self);
        say(Said::Worked { seat, work, took: began.elapsed() });
    }

    /// Every seat ends with the engine, through the same release a trainer tells: detached,
    /// its optimizer released, its last reference dropped, then said Released. One native code keeps
    /// stays quarantined, its guards kept, and goes with the context.
    pub(super) fn end_learning(&mut self, why: &str) {
        self.drain_walk();
        self.learning.refuse_waiting(why);
        let seats: Vec<SeatId> = self.learning.seats.keys().copied().collect();
        for seat in seats {
            self.release(seat);
        }
    }

    /// A command this seat cannot take now: it stays as it was.
    fn keep(&mut self, seat: SeatId, entry: Entry, why: &str) {
        self.learning.seats.insert(seat, entry);
        say(Said::Seat { seat, state: SeatState::Kept { why: why.into() } });
    }

    /// A seat told for a resident is measured once a turn of this hosting has come from her: her lessons bind the
    /// stream she is on (`learn_placed`), and before her first turn nothing says which that is. Until then it waits,
    /// unmeasured and holding nothing, and her first admitted turn measures it (`Learning::placed`): a wait that ends
    /// on the event it waits for, never a refusal the trainer would have to tell again.
    fn measure_placed(&mut self, sized: Measuring) {
        if self.learning.seats.contains_key(&sized.seat) || self.hosted.on(sized.mind).is_some() {
            return self.measure(sized);
        }
        say(self.learning.await_her_turn(sized));
    }

    fn measure(&mut self, sized: Measuring) {
        let Measuring { seat, mind, shadow, optimizer, rows } = sized;
        if self.learning.seats.contains_key(&seat) {
            return say(Said::Seat { seat, state: SeatState::Kept { why: "the seat is already measured".into() } });
        }
        let weights = match &shadow {
            ShadowSource::Fresh(fresh) => self.model.measure_fresh_shadow(&FreshGeometry {
                rank: fresh.rank,
                alpha: fresh.alpha,
                targets: &fresh.targets,
                seed: fresh.seed,
                top_layers: fresh.top_layers,
            }),
            ShadowSource::Generation(dir) => self.model.measure_adapter(&dir.join("adapter.gguf")),
        };
        match weights {
            Ok(weights) => {
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase: Phase::Measured { source: shadow } });
                say(Said::Seat { seat, state: SeatState::Measured { weights } });
            }
            Err(refusal) => say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } }), // cold: refusal path of a seat
        }
    }

    fn load(&mut self, seat: SeatId, fit: Fit) {
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return say(Said::Seat { seat, state: SeatState::Refused { why: "load of a seat never measured".into() } });
        };
        let source = match entry.phase {
            Phase::Measured { source } => source,
            // loaded already, told a smaller fit (what it measured no longer leases beside what others took since):
            // its shadow is measured again within it, a smaller tile of her reply, never reloaded
            Phase::Loaded { shadow } => return self.measure_seat(seat, Unmeasured { mind: entry.mind, optimizer: entry.optimizer, rows: entry.rows }, shadow, fit),
            phase => return self.keep(seat, Entry { phase, ..entry }, "load of a seat past measuring"),
        };
        let loaded = match &source {
            // Written where nothing else reads it, loaded, and removed: the shadow lives in memory, and
            // only a checkpoint makes it durable.
            ShadowSource::Fresh(fresh) => {
                let path = std::env::temp_dir().join(format!("continuum-shadow-{}.gguf", seat.0));
                let geometry = FreshGeometry { rank: fresh.rank, alpha: fresh.alpha, targets: &fresh.targets, seed: fresh.seed, top_layers: fresh.top_layers };
                if let Err(refusal) = self.model.write_fresh_shadow(&path, &geometry) {
                    return say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } }); // cold: refusal path of a seat
                }
                let loaded = self.model.load_lora(&path);
                if let Err(kept) = std::fs::remove_file(&path) {
                    continuum_base::probe!(class = "learning.shadow_file.kept", path = %path.display(), error = %kept, "the fresh shadow's scratch file stays on disk");
                }
                loaded
            }
            ShadowSource::Generation(dir) => self.model.load_lora(dir.join("adapter.gguf")),
        };
        let shadow = match loaded {
            // Recompute on: the backward keeps each layer's residual and recomputes the rest (fork 095ae6d89, the
            // 5090: training graph 692 -> 277 MiB on a 1.5B and 718 -> 407 MiB on the qwen35 hybrid, losses equal,
            // +5-15% time). Off, Atlas's step asked 19.9 GB of governed VRAM with 1.5 GB free (the M5, 2026-11-30
            // 04:37Z) and no step committed: learning in place has to fit beside serving, and time is the cheaper lever.
            Ok(adapter) => {
                let storage = match self.gene_block(entry.mind, seat, &source) {
                    Ok(storage) => storage,
                    Err(unplaced) => return say(Said::Seat { seat, state: SeatState::Refused { why: unplaced.to_string().into() } }), // cold: refusal path of a seat
                };
                Arc::new(Shadow { adapter: Arc::new(adapter), optimizer: entry.optimizer, recompute: true, walk: Planned::default(), storage })
            }
            Err(why) => return say(Said::Seat { seat, state: SeatState::Refused { why: why.into() } }),
        };
        self.measure_seat(seat, Unmeasured { mind: entry.mind, optimizer: entry.optimizer, rows: entry.rows }, shadow, fit);
    }

    /// Measure a loaded `shadow` within `fit` and say it Loaded: on its first load, and again when the trainer tells
    /// a smaller fit because what it measured no longer leases beside what others took since.
    fn measure_seat(&mut self, seat: SeatId, entry: Unmeasured, shadow: Arc<Shadow>, fit: Fit) {
        let Unmeasured { mind: persona, optimizer: rate, rows: entry_rows } = entry;
        let mind = mind_of(persona);
        let measured = self.engine.attach_shadow(mind, &shadow).and_then(|()| self.measure_within(mind, &shadow, entry_rows, fit));
        // Off the context before the shadow can be dropped; if that is not confirmed, the engine
        // holds it until a release proves it off.
        if let Err(attached) = self.engine.detach_shadow(mind) {
            self.learning.seats.insert(seat, Entry { mind: persona, optimizer: rate, rows: entry_rows, phase: Phase::Quarantined { shadow, retained: false } });
            return say(Said::Seat { seat, state: SeatState::Quarantined { why: attached.to_string().into() } });
        }
        match measured {
            Ok(Fitted { price, widest, workspace }) => {
                let rows = || price.optimizer.iter().chain(&price.workspace);
                let bytes = |role: llama::MemoryRole| rows().filter(|row| row.role == role && !row.host).map(|row| row.bytes).sum::<u64>();
                continuum_base::probe!(class = "learning.seat.measured", persona = %persona.0, tile = price.tile.get(), widest = widest.get(),
                    reply_rows = entry_rows.reply().get(), lesson_rows = entry_rows.whole().get(),
                    optimizer_device = bytes(llama::MemoryRole::OptimizerStatic), workspace_required = bytes(llama::MemoryRole::SharedComputeRequired),
                    workspace_held = bytes(llama::MemoryRole::SharedComputeHeld), workspace_growth = bytes(llama::MemoryRole::SharedComputeGrowth),
                    host = rows().filter(|row| row.host && row.role.leases()).map(|row| row.bytes).sum::<u64>(),
                    "what one learning step was measured to need, by role: where its memory goes");
                // her whole reply kept: a refit measures from it again
                self.learning.seats.insert(seat, Entry { mind: persona, optimizer: rate, rows: entry_rows, phase: Phase::Loaded { shadow } });
                say(Said::Seat { seat, state: SeatState::Loaded { price, workspace, lesson_rows: entry_rows.whole() } });
            }
            Err(refusal) => {
                // Detached: the last reference goes before the trainer hears nothing remains.
                drop(shadow);
                say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } }); // cold: refusal path of a seat
            }
        }
    }

    /// Price `shadow` for the widest tile of her reply that `fit` holds, her whole lesson read: the reply learns in
    /// tiles of that many rows through the exact walk (`LearnRun::tile`), the same update as one graph, so a short fit
    /// is met by a smaller tile, never by cutting what she reads. Priced at both ends of what a tile can be, then at the
    /// tile between them the line says fits. A tile priced past the fit (a cost with a step the line misses) becomes
    /// the upper end and the line is solved again below it, so the price returned is within the fit or is one row:
    /// returned unchecked, the trainer's lease refused it and its refit chose the same tile again, without end
    /// (Cormac on #6589). Each round is strictly narrower and allocates nothing. (The 5090 12-08: Kimi's 3,059-row
    /// correction measured as one graph asked 12.90 GB of workspace growth with 30 MB grantable.)
    fn measure_within(&mut self, mind: MindId, shadow: &Shadow, rows: LessonRows, fit: Fit) -> Result<Fitted, continuum_persona_engine::residency::TierRefusal> {
        use continuum_persona_engine::residency::{Native, TierRefusal};
        let overflows = || TierRefusal { tier: "unified", mind, reason: "her seat's price overflows a byte count", native: Native::NotAsked };
        let widest = self.engine.measure_shadow(mind, shadow, rows, rows.reply())?;
        let least = self.engine.measure_shadow(mind, shadow, rows, std::num::NonZeroU32::MIN)?;
        let (workspace, widest_tile) = (TileLine::workspace(&least, &widest).ok_or_else(overflows)?, widest.tile);
        let mut most = widest;
        let price = loop {
            let tile = fit.tile(&least, &most).ok_or_else(overflows)?;
            if tile == most.tile {
                break most; // the line holds it whole
            }
            if tile == least.tile {
                break least; // one row, never none
            }
            let priced = self.engine.measure_shadow(mind, shadow, rows, tile)?;
            if fit.holds(&priced).ok_or_else(overflows)? {
                break priced;
            }
            most = priced;
        };
        Ok(Fitted { price, widest: widest_tile, workspace })
    }

    fn seat(&mut self, seated: Seat) {
        let Seat { seat, lease } = seated;
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return say(Said::Seat { seat, state: SeatState::Refused { why: "seat of a seat never loaded".into() } });
        };
        let shadow = match entry.phase {
            Phase::Loaded { shadow } => shadow,
            phase => return self.keep(seat, Entry { phase, ..entry }, "seat of a seat not loaded"),
        };
        match self.engine.retain_shadow(&shadow, lease) {
            Ok(()) => {
                self.learning.seats.insert(seat, Entry { phase: Phase::Seated { shadow }, ..entry });
                say(Said::Seat { seat, state: SeatState::Seated { optimizer: OptimizerStart::Cold } });
            }
            Err(_lease) => self.keep(seat, Entry { phase: Phase::Loaded { shadow }, ..entry }, "native code refused to retain the shadow"),
        }
    }

    fn checkpoint(&mut self, seat: SeatId, into: &std::path::Path, binding: &str) {
        let outcome = match self.learning.seats.get(&seat) {
            Some(Entry { mind, phase: Phase::Seated { shadow }, .. }) => match self.engine.save_shadow(mind_of(*mind), shadow, into, binding) {
                Ok(steps) => GenerationOutcome::Saved { into: into.to_path_buf(), steps },
                Err(refusal) => GenerationOutcome::Refused { why: refusal.to_string().into() }, // cold: a refused generation
            },
            _ => GenerationOutcome::Refused { why: "checkpoint of a seat not seated".into() },
        };
        say(Said::Generation { seat, outcome });
    }

    /// Page a seated shadow's optimizer out: it stays seated. A device whose optimizer is native memory (no block of
    /// ours, until the staging ring carries it) keeps it, said as Kept, so the trainer's lease stays whole.
    fn demote(&mut self, seat: SeatId) {
        let state = match self.learning.seats.get(&seat) {
            Some(Entry { mind, phase: Phase::Seated { shadow }, .. }) => match self.engine.demote_shadow(mind_of(*mind), shadow) {
                Ok(llama::Demoted::Paged { resident }) => SeatState::Demoted { resident },
                Ok(llama::Demoted::NotGiven) => SeatState::Kept { why: "her optimizer is native memory on this device: nothing of ours to page".into() },
                Err(refusal) => SeatState::Kept { why: refusal.to_string().into() }, // cold: refusal path of a seat
            },
            Some(_) => SeatState::Kept { why: "demote of a seat not seated".into() },
            None => SeatState::Refused { why: "demote of a seat this engine does not hold".into() },
        };
        say(Said::Seat { seat, state });
    }

    fn release(&mut self, seat: SeatId) {
        self.learning.forget_unplaced(seat);
        self.end_lesson_stream(seat);
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return say(Said::Seat { seat, state: SeatState::Released });
        };
        let mind = mind_of(entry.mind);
        let (shadow, retained) = match entry.phase {
            Phase::Measured { .. } => (None, false),
            // Detached since its measure: dropping it frees its weights.
            Phase::Loaded { shadow } => (Some(shadow), false),
            Phase::Seated { shadow } => (Some(shadow), true),
            Phase::Quarantined { shadow, retained } => {
                if let Err(attached) = self.engine.detach_shadow(mind) {
                    self.learning.seats.insert(seat, Entry { phase: Phase::Quarantined { shadow, retained }, ..entry });
                    return say(Said::Seat { seat, state: SeatState::ReleaseRefused { why: attached.to_string().into() } });
                }
                (Some(shadow), retained)
            }
        };
        let released = match (&shadow, retained) {
            // The lease view drops here; the trainer releases its guards on hearing Released.
            (Some(held), true) => self.engine.release_shadow(mind, held).map(drop),
            _ => Ok(()),
        };
        if let Err(refusal) = released {
            if let Some(shadow) = shadow {
                self.learning.seats.insert(seat, Entry { phase: Phase::Quarantined { shadow, retained: true }, ..entry });
            }
            return say(Said::Seat { seat, state: SeatState::ReleaseRefused { why: refusal.to_string().into() } }); // cold: a quarantined seat
        }
        // The last native reference goes before the trainer hears nothing remains.
        drop(shadow);
        // her live optimizer block goes with the seat: what lasts is the generation a checkpoint cloned from it
        if self.store.is_some() {
            let path = gene_block_path(&self.live, entry.mind, seat);
            if let Err(kept) = std::fs::remove_file(&path) {
                if kept.kind() != std::io::ErrorKind::NotFound {
                    continuum_base::probe!(class = "learning.gene_block_kept", path = %path.display(), error = %kept,
                        "a released seat's optimizer block stays on disk");
                }
            }
        }
        say(Said::Seat { seat, state: SeatState::Released });
    }

    fn lesson(&mut self, lesson: Lesson, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) {
        let Lesson { seat, step, rendered, tile, admission } = lesson;
        let refused = |why: String| say(Said::Step { seat, step, outcome: StepOutcome::Refused { why: why.into() } });
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return refused("a lesson for a seat never seated".into());
        };
        let Entry { mind, optimizer, rows, phase } = entry;
        let shadow = match phase {
            Phase::Seated { shadow } => shadow,
            other => {
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase: other });
                return refused("a lesson for a seat not seated".into());
            }
        };
        // Taken out while she learns (binding her needs the whole driver); put back whatever happens.
        match self.learn_placed(Seated { seat, mind, rows, tile, shadow: &shadow, rendered: &rendered }, admission, go_on, turns_wait) {
            // her reply is open: the seat is the walk's until it ends
            Placed::Open { learns_as, tile, context } => self.walk_on(Walk::new(Walker { seat, mind, optimizer, rows, shadow }, step, Opened { learns_as, tile, context }), go_on, turns_wait),
            Placed::Ended(outcome) => {
                // a lesson told again (Unchanged) finds what its stream prefilled; any other end is done with it
                if !matches!(outcome, StepOutcome::Unchanged) {
                    self.end_lesson_stream(seat);
                }
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase: Phase::Seated { shadow } });
                say(Said::Step { seat, step, outcome });
            }
        }
    }

    /// Bring one rendered lesson to where it learns (`lesson_stream::place_of`): her own sequence when she holds its
    /// whole context, otherwise the seat's lesson stream, prefilled to the lesson's context. There her reply is
    /// begun under her shadow and left open for the walk, or the lesson ends here: refused, too long, or yielded to a
    /// turn between two batches of its prefill (`Unchanged`: told again, it starts where it stopped).
    fn learn_placed(&mut self, seated: Seated<'_>, admission: Box<dyn ReplyAdmission>, go_on: &mut dyn FnMut() -> bool, turns_wait: bool) -> Placed {
        let refused = |why: String| Placed::Ended(StepOutcome::Refused { why: why.into() });
        // A lesson names the resident, and her genes and what she holds are a stream's: each activity of hers has its
        // own. She is bound on the one she is on, where `place_of` reads whether it holds the lesson's context. Nothing
        // is ever bound under her own id (IN-PROCESS-LEARNING.md, "One shadow for all of her streams"): that made a
        // stream no turn of hers continues. A seat is measured only once a turn of hers was admitted
        // (`measure_placed`), so she is on none here only when her hosting ended since: the lesson is refused.
        let Some(hers) = self.hosted.on(seated.mind) else {
            return refused("she is hosted on no stream of this Core: her hosting ended after her seat was measured".into());
        };
        if let Err(unbound) = self.switch_to(hers, Tenure::Resident) {
            return refused(format!("she could not be bound to learn: {unbound}"));
        }
        // her genes and what she holds, read while she is the active mind: a resumed mind's adapters are loaded again
        // from the files kept with her blocks, so she learns whether or not a turn of hers has handed them back
        let Some(her) = self.engine.active_mut() else {
            return refused("she was not bound to learn".into());
        };
        let shared = match super::lesson_stream::shared_of(her.parts().tokens.tokens(), seated.rendered) {
            Ok(shared) => shared,
            Err(why) => return refused(why.into()),
        };
        let reply = seated.rendered.tokens.len().saturating_sub(seated.rendered.reply_from);
        // where a re-rendered lesson leaves her sent view, by shape alone (no id or text leaves the capture): the
        // control tokens before the first difference count the template markers it lies after, and each side says
        // whether its differing token is one
        let held_tokens = her.parts().tokens.tokens();
        let markers_before = held_tokens.iter().take(shared.shared).filter(|token| self.model.is_control_token(**token)).count();
        let held_at = held_tokens.get(shared.shared).map(|token| self.model.is_control_token(*token));
        let lesson_at = seated.rendered.tokens.get(shared.shared).map(|token| self.model.is_control_token(*token));
        continuum_base::probe!(class = "learning.lesson.own_stream", seat = %seated.seat.0, persona = %seated.mind.0,
            shared = shared.shared as u64, context = shared.context as u64, held = shared.held as u64, reply = reply as u64,
            markers_before = markers_before as u64, held_control = ?held_at, lesson_control = ?lesson_at,
            "a lesson learns on its own stream: her sequence is not cut, and her turns are served between its units");
        let basis = her.parts().genome.clone();
        let brought = match her.parts_mut().genome.held_or_loaded(self.model, &self.genes) {
            Ok(genes) => match self.bind_lesson_stream(seated.seat) {
                Ok(stream) => self.prefill_lesson_stream(seated.rendered, &basis, &genes, go_on, turns_wait, self.lane.learning_rows()).map(|()| stream),
                Err(unbound) => Err(Unbrought::Refused(format!("the lesson's stream could not be bound: {unbound}"))),
            },
            Err(why) => Err(Unbrought::Refused(why)),
        };
        let mind = match brought {
            Ok(bound) => mind_of(bound),
            // a turn waits: what was prefilled stays on the lesson's stream, so the lesson told again starts there
            Err(Unbrought::Yielded) => return Placed::Ended(StepOutcome::Unchanged),
            Err(Unbrought::Refused(why)) => return refused(format!("the lesson's context could not be reached: {why}")),
        };
        // the tokens held where it learns, read where they lie (130k tokens is 520 KB): never cloned to be read. They
        // end at the lesson's context, so the reply is the reply rows alone
        // its tiles are the lane's to size, never wider than her workspace holds: once, here, for the whole walk. What each
        // unit trains of one is decided as the walk goes (`Driver::walk_on`)
        let context = seated.rendered.reply_from as u64; // usize to u64: lossless on every target we build
        let tile = self.lane.learning_tile(context, seated.tile);
        let reply = match self.engine.active_mut() {
            Some(bound) => reply_for(mind, bound.parts().tokens.tokens(), seated.rendered, tile),
            None => return refused("nothing was bound after reaching the lesson's context".into()),
        };
        let Some(reply) = reply else {
            return refused("the lesson has no reply past its context".into());
        };
        // her workspace was sized for a tile of her reply over a lesson of these rows: a reply of any length learns in
        // those tiles; a longer lesson is measured again
        let Some(lesson) = seated.rendered.rows() else {
            return refused("the lesson renders to no rows a seat can hold".into());
        };
        if lesson.whole() > seated.rows.whole() {
            return Placed::Ended(StepOutcome::TooLong { need: lesson.whole() });
        }
        if let Err(refusal) = self.engine.attach_shadow(mind, seated.shadow) {
            return refused(refusal.to_string()); // cold: a refused learning step
        }
        match self.engine.learn_begin(seated.shadow, &reply, admission) {
            Ok(()) => Placed::Open { learns_as: mind, tile, context },
            // refused before any native state changed: the shadow comes off again
            Err((refusal, _admission)) => match self.engine.detach_shadow(mind) {
                Ok(()) => refused(refusal.to_string()), // cold: a refused learning step
                Err(attached) => refused(format!("{refusal}; and her shadow would not come off: {attached}")), // cold: a refused learning step
            },
        }
    }
}

/// Where a lesson was brought to.
enum Placed {
    /// Her reply is begun and open on the tier: the walk works it, in tiles of `tile` rows lying past `context`.
    Open { learns_as: MindId, tile: std::num::NonZeroU32, context: u64 },
    /// The lesson ended before its reply began.
    Ended(StepOutcome),
}

/// Why a lesson's context was not reached: a turn waited between two batches of its prefill, or the
/// engine refused a step of it.
pub(super) enum Unbrought {
    Yielded,
    Refused(String),
}

impl From<String> for Unbrought {
    fn from(why: String) -> Self {
        Unbrought::Refused(why)
    }
}

impl From<&str> for Unbrought {
    fn from(why: &str) -> Self {
        Unbrought::Refused(why.to_string()) // cold: a mind that could not be brought
    }
}

/// A seat's price within its fit, the widest tile her reply runs when more is held, and its workspace at every tile.
struct Fitted {
    price: Price<llama::MemoryRow>,
    widest: std::num::NonZeroU32,
    workspace: TileLine,
}

/// A seated lesson's inputs: whose, how long a lesson it was measured for, its shadow and its tokens.
struct Seated<'a> {
    seat: SeatId,
    mind: PersonaId,
    rows: LessonRows,
    /// The reply rows a tile learns at once, as the trainer sized it from what her lease holds now.
    tile: std::num::NonZeroU32,
    shadow: &'a Shadow,
    rendered: &'a Rendered,
}

/// Her reply on the sequence it learns on: from the longest prefix that sequence holds of the lesson (never past the
/// token before her reply, whose label is the reply's first token), the lesson's tokens with a label
/// on every one whose next token is hers, and the tail she held past that prefix, restored after.
fn reply_for(mind: MindId, held: &[i32], rendered: &Rendered, tile: std::num::NonZeroU32) -> Option<LearnReply> {
    let last_context = rendered.reply_from.checked_sub(1)?;
    let n_cached = common_prefix(held, &rendered.tokens).min(last_context);
    let tokens = rendered.tokens[n_cached..].to_vec();
    let labels = (n_cached..rendered.tokens.len())
        .map(|at| match rendered.tokens.get(at + 1) {
            Some(&next) if at + 1 >= rendered.reply_from => Label::Target(next),
            _ => Label::Unlabelled,
        })
        .collect();
    let restore = held[n_cached..].to_vec();
    Some(LearnReply { mind, n_cached: i32::try_from(n_cached).ok()?, tokens, labels, restore, tile })
}

/// The first of `jobs` that gives memory back, is not of the seat `walking`, and has no job of its own seat before it.
fn first_giving_back(jobs: &VecDeque<Job>, walking: SeatId) -> Option<usize> {
    jobs.iter().enumerate().find_map(|(at, job)| {
        let first_of_its_seat = || !jobs.iter().take(at).any(|before| before.seat() == job.seat());
        (job.gives_back() && job.seat() != walking && first_of_its_seat()).then_some(at)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on afbd5eb576): a walk with no room holding back the release that would make it some, so both
    // wait for ever; a release let past what was told for its own seat before it; and the walk's own page-out taken for relief.
    #[test]
    fn a_walk_with_no_room_lets_by_what_would_make_it_room() {
        let [walking, idle, busy] = [(); 3].map(|()| SeatId(uuid::Uuid::new_v4()));
        let (release, demote) = (|seat| Job::Told(Told::Release { seat }), |seat| Job::Told(Told::Demote { seat }));
        let unmeasured = |seat| Job::Unmeasured { seat, why: "unrendered".into() };
        assert_eq!(first_giving_back(&[unmeasured(busy), demote(walking), release(idle)].into(), walking), Some(2));
        assert_eq!(first_giving_back(&[unmeasured(busy), release(busy), demote(idle)].into(), walking), Some(2), "busy's own work is told first");
        assert_eq!(first_giving_back(&[demote(walking), unmeasured(idle)].into(), walking), None);
    }

    /// A seat told for the mind numbered `mind`, sized for one row.
    fn told(mind: u128) -> Measuring {
        let fresh = crate::inference::learning::FreshShadow { name: "waits".into(), rank: 4, alpha: 8.0, targets: Vec::new(), top_layers: 0, seed: 7 };
        let rows = LessonRows::new(std::num::NonZeroU32::MIN, std::num::NonZeroU32::MIN).expect("test: one row");
        Measuring { seat: SeatId(uuid::Uuid::new_v4()), mind: PersonaId(uuid::Uuid::from_u128(mind)), shadow: ShadowSource::Fresh(fresh), optimizer: Optimizer::adamw(1e-3), rows }
    }

    // what this catches: a reply that labels her context (teaching her what she was told), misses
    // her reply's first token, or restores anything but the exact tail she held.
    #[test]
    fn her_reply_learns_from_the_prefix_she_holds_and_restores_her_tail() {
        let rendered = Rendered { tokens: vec![1, 2, 3, 4, 50, 51], reply_from: 4 };
        let held = [1, 2, 9, 9];
        let reply = reply_for(mind_of(PersonaId(uuid::Uuid::nil())), &held, &rendered, std::num::NonZeroU32::MIN).expect("test: a reply");
        assert_eq!(reply.n_cached, 2, "learned from the prefix she holds");
        assert_eq!(reply.tokens, vec![3, 4, 50, 51]);
        assert_eq!(reply.labels, vec![Label::Unlabelled, Label::Target(50), Label::Target(51), Label::Unlabelled], "only her reply is a target");
        assert_eq!(reply.restore, vec![9, 9], "her exact tail comes back");
    }

    // what this catches: a seat told before any turn of hers left waiting after her first turn (her lessons would
    // never learn), measured for another mind's turn, or still told something after its release or the engine's end.
    #[test]
    fn a_seat_told_before_her_first_turn_is_measured_by_it_and_by_no_other_minds() {
        let (aiko, benchy) = (PersonaId(uuid::Uuid::from_u128(1)), PersonaId(uuid::Uuid::from_u128(2)));
        let mut learning = Learning::default();
        let (first, second, theirs) = (told(1), told(1), told(2));
        let (first_seat, second_seat, their_seat) = (first.seat, second.seat, theirs.seat);
        learning.unplaced.extend([first, theirs, second]);
        assert!(!learning.waiting(), "a seat that waits for her turn is no work for the lane");

        learning.forget_unplaced(second_seat);
        learning.placed(aiko);
        let measured = learning.waiting.iter().map(|job| match job { Job::Measure(sized) => sized.seat, _ => panic!("only a measure waits") });
        assert!(measured.eq([first_seat]), "her first turn measures her seat, and not the one released while it waited");
        assert!(learning.unplaced.iter().map(|told| told.seat).eq([their_seat]), "another mind's seat waits for her own turn");
        learning.placed(benchy);
        assert!(learning.unplaced.is_empty() && learning.waiting_jobs() == 2, "each mind's first turn measures her own");
    }

    // what this catches (card 347f2b07): a seat waiting for her first turn that the trainer never hears of, so it keeps
    // the memory it was granted for a mind who may never turn here.
    #[test]
    fn a_seat_that_waits_for_her_turn_says_so() {
        let hers = told(1);
        let seat = hers.seat;
        let mut learning = Learning::default();
        assert_eq!(learning.await_her_turn(hers), Said::Seat { seat, state: SeatState::AwaitsHerTurn });
        assert!(!learning.waiting() && learning.unplaced.len() == 1, "she waits, and is no work for the lane");
    }

    // what this catches (regression for Codex's finding on #6574 fdbd0f2e71): her first turn put a seat that waited
    // behind what was told for it meanwhile, so its Release (or Unmeasured) was worked first, said the seat ended,
    // and the measure then registered a seat nobody would release. It goes back where it was told: ahead of both,
    // the other waiting jobs after it in their order, and another mind's seat still waiting for her own turn.
    #[test]
    fn a_seat_that_waited_is_measured_before_what_was_told_for_it_meanwhile() {
        let (hers, hers_too, theirs) = (told(1), told(1), told(2));
        let (seat, other_seat, their_seat, ready_seat) = (hers.seat, hers_too.seat, theirs.seat, SeatId(uuid::Uuid::new_v4()));
        let mut learning = Learning::default();
        learning.unplaced.extend([hers, theirs, hers_too]);
        learning.queue(Job::Told(Told::Release { seat }));
        learning.queue(Job::Unmeasured { seat: other_seat, why: "unrendered".into() });
        learning.queue(Job::Told(Told::Release { seat: ready_seat }));

        learning.placed(PersonaId(uuid::Uuid::from_u128(1)));
        let order = learning.waiting.iter().map(|job| match job {
            Job::Measure(sized) => ("measure", sized.seat),
            Job::Told(Told::Release { seat }) => ("release", *seat),
            Job::Unmeasured { seat, .. } => ("unmeasured", *seat),
            _ => panic!("only what this test queued waits"),
        });
        let as_told = [("measure", seat), ("measure", other_seat), ("release", seat), ("unmeasured", other_seat), ("release", ready_seat)];
        assert!(order.eq(as_told), "each seat's measure comes before what was told for it while it waited, and nothing else moved");
        assert!(learning.unplaced.iter().map(|told| told.seat).eq([their_seat]), "another mind's seat waits for her own turn");
    }

    // what this catches: a lesson she already holds whole learned from past her reply's start, so
    // its first token would never be a target.
    #[test]
    fn a_lesson_she_holds_whole_still_learns_her_reply_from_its_first_token() {
        let rendered = Rendered { tokens: vec![1, 2, 3, 50], reply_from: 3 };
        let reply = reply_for(mind_of(PersonaId(uuid::Uuid::nil())), &[1, 2, 3, 50, 7], &rendered, std::num::NonZeroU32::MIN).expect("test: a reply");
        assert_eq!(reply.n_cached, 2);
        assert_eq!(reply.labels, vec![Label::Target(50), Label::Unlabelled]);
        assert_eq!(reply.restore, vec![3, 50, 7]);
    }
}

/// Her live optimizer block for one seat, in this core's live directory.
/// Her saved optimizer block could not be copied into place for this seat: where it was, and why.
#[derive(Debug, thiserror::Error)]
#[error("her saved optimizer block {} could not be copied: {failed}", saved.display())]
struct GeneBlockUnplaced {
    saved: std::path::PathBuf,
    #[source]
    failed: std::io::Error,
}

fn gene_block_path(home: &std::path::Path, mind: PersonaId, seat: SeatId) -> std::path::PathBuf {
    home.join(format!("{}.{}.opt", mind.0, seat.0))
}
