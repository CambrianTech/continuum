//! The driver's learning (IN-PROCESS-LEARNING.md, L2): what the trainer told, worked on the engine's
//! one thread between her turns, never during one. Every outcome is said on `learning/said`; nothing
//! waits on an answer.
//!
//! A seat goes Measure (a dry run: nothing allocated) → Load (its weights, then its optimizer and
//! workspace measured) → Seat (retained under the optimizer lease) → Learn / Checkpoint → Release.
//! A lesson binds her and learns on her own sequence from the longest prefix she holds, asking
//! between chunks whether a turn is waiting; one waiting drains it, so a turn waits at most one chunk.

use std::collections::{HashMap, VecDeque};

use std::sync::Arc;

use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::LessonRows;
use continuum_persona_engine::turn::common_prefix;
use continuum_persona_llama::LearnReply;
use llama::{Finished, FreshGeometry, Label, Optimizer, ReplyAdmission, Shadow, Walk};

use super::Driver;

mod pace;
use crate::inference::backends::persona_scheduler::lesson::Rendered;
use crate::inference::learning::{
    say, Fit, GenerationOutcome, Learning as Told, OptimizerStart, Said, Seat, SeatId, SeatKind, SeatState, ShadowSource, StepId, StepOutcome,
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
    pub(crate) sized: SeatSize,
}

/// How a seat to measure is sized, by the gene it trains (`Sizing`): a trait's seat by its credit
/// lesson rendered into rows, her continuous seat by nothing but its optimizer.
pub(crate) enum SeatSize {
    Continuous,
    Trait(LessonRows),
}

/// One lesson for a seat, rendered, with its workspace admission view.
pub(crate) struct Lesson {
    pub(crate) seat: SeatId,
    pub(crate) step: StepId,
    pub(crate) rendered: Rendered,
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
        }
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
            Job::Told(Told::Release { seat }) => say(Said::Seat { seat, state: SeatState::Kept { why } }),
        }
    }
}

/// The learning the driver holds: its seats and what waits to be done.
#[derive(Default)]
pub(super) struct Learning {
    seats: HashMap<SeatId, Entry>,
    waiting: VecDeque<Job>,
    /// How many of her newest prefill rows learn in a step (`pace.rs`).
    pace: pace::LearnPace,
}

impl Learning {
    /// What her next prefill step learns: into her seated shadow, her newest rows at the measured pace. `None` while
    /// she holds no seated shadow. Each row counts 1 (the fork.s unweighted loss) until her relevance reaches the step.
    pub(super) fn learns_for(&mut self, persona: PersonaId) -> Option<continuum_persona_llama::Learns> {
        let shadow = self.seats.values().find_map(|entry| match &entry.phase {
            Phase::Seated { shadow } if entry.mind == persona && entry.kind == SeatKind::Continuous => Some(Arc::clone(shadow)),
            _ => None,
        })?;
        // one prefill step in the cycle learns (`pace.rs`): the others serve only
        let newest = self.pace.this_step()?;
        Some(continuum_persona_llama::Learns { shadow, weight: 1.0, newest })
    }

    pub(super) fn pace(&mut self) -> &mut pace::LearnPace {
        &mut self.pace
    }

    pub(super) fn queue(&mut self, job: Job) {
        self.waiting.push_back(job);
    }

    /// How many jobs wait: the learning backlog the lane counts in the background class.
    pub(super) fn waiting_jobs(&self) -> usize {
        self.waiting.len()
    }

    pub(super) fn waiting(&self) -> bool {
        !self.waiting.is_empty()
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
    }
}

/// One seat: whose, how it learns, how long a lesson it is sized for, and how far along it is.
struct Entry {
    mind: PersonaId,
    optimizer: Optimizer,
    rows: LessonRows,
    phase: Phase,
    kind: SeatKind,
    /// The optimizer steps her shadow had committed when the engine last said so.
    committed: u64,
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
    /// After a prefill step of hers that learned: say her continuous seat's committed steps when they moved, so the
    /// trainer's checkpoint gate reads the progress she made serving (the fork commits inside the step and says
    /// nothing).
    pub(super) fn say_committed(&mut self, persona: PersonaId) {
        // her seated continuous seat, the one her serving rows learn into (`learns_for`): never a measured one beside it
        let Some((&seat, entry)) = self
            .learning
            .seats
            .iter_mut()
            .find(|(_, entry)| entry.mind == persona && entry.kind == SeatKind::Continuous && matches!(entry.phase, Phase::Seated { .. }))
        else {
            return;
        };
        let Phase::Seated { shadow } = &entry.phase else { return };
        match self.engine.shadow_committed(mind_of(persona), shadow) {
            Ok(steps) if steps > entry.committed => {
                entry.committed = steps;
                say(Said::Committed { seat, steps });
            }
            Ok(_) => {}
            Err(refusal) => continuum_base::probe!(class = "learning.committed_unread", persona = %persona.0, refusal = %refusal,
                "her continuous seat's committed steps could not be read"),
        }
    }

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

    /// Work the oldest waiting job. `go_on` says whether no turn waits.
    pub(super) fn learn_next(&mut self, go_on: &mut dyn FnMut() -> bool) {
        // timed whole: the lane's background class counts it as service and learns a job's cost
        let started = std::time::Instant::now();
        let kind = self.learning.waiting.front().map(Job::kind);
        self.work_next(go_on);
        let took = started.elapsed();
        self.lane.learned(took);
        // each job's engine-thread time, by kind: how much of a slow turn was learning (Cormac, the 5090's
        // 4c3e window: a cold 162,435-token prefill unfinished at 854 s beside 13 Loads)
        continuum_base::probe!(class = "learning.job", kind = kind.unwrap_or("none"), ms = took.as_millis() as u64, // unwrap_or: no job was waiting, the pass did nothing
            "one learning job on the engine thread");
        // a job may grow the workspace or add or free a seat's buffers: the board holds what the Core holds now
        self.on_board.read(self.engine.tier());
    }

    fn work_next(&mut self, go_on: &mut dyn FnMut() -> bool) {
        let Some(job) = self.learning.waiting.pop_front() else { return };
        match job {
            Job::Measure(sized) => self.measure(sized),
            Job::Unmeasured { seat, why } => {
                let state = if self.learning.seats.contains_key(&seat) { SeatState::Kept { why } } else { SeatState::Refused { why } };
                say(Said::Seat { seat, state });
            }
            told @ Job::Told(Told::Measure(_)) => told.refuse("the measure reached the engine unrendered"),
            Job::Told(Told::Load { seat, fit }) => self.load(seat, fit),
            Job::Told(Told::Seat(seated)) => self.seat(seated),
            Job::Told(Told::Checkpoint { seat, into, binding }) => self.checkpoint(seat, &into, &binding),
            Job::Told(Told::Release { seat }) => self.release(seat),
            Job::Learn(lesson) => self.lesson(lesson, go_on),
            // A lesson is rendered before it is queued; one that arrives unrendered is refused.
            told @ Job::Told(Told::Learn(_)) => told.refuse("the lesson reached the engine unrendered"),
        }
    }

    /// Every seat ends with the engine, through the same release a trainer tells: detached,
    /// its optimizer released, its last reference dropped, then said Released. One native code keeps
    /// stays quarantined, its guards kept, and goes with the context.
    pub(super) fn end_learning(&mut self, why: &str) {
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

    fn measure(&mut self, sized: Measuring) {
        let Measuring { seat, mind, shadow, optimizer, sized } = sized;
        // Her continuous seat sizes no lesson; its rows are the interim optimizer measure's (`load`).
        let (kind, rows) = match sized {
            SeatSize::Continuous => (SeatKind::Continuous, LessonRows::reply_only(std::num::NonZeroU32::MIN)),
            SeatSize::Trait(rows) => (SeatKind::Trait, rows),
        };
        if self.learning.seats.contains_key(&seat) {
            return say(Said::Seat { seat, state: SeatState::Kept { why: "the seat is already measured".into() } });
        }
        if holds_continuous(self.learning.seats.values(), mind, kind) {
            return say(Said::Seat { seat, state: SeatState::Refused { why: "she already has a continuous seat: her serving rows learn into one shadow".into() } });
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
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase: Phase::Measured { source: shadow }, kind, committed: 0 });
                say(Said::Seat { seat, state: SeatState::Measured { weights } });
            }
            Err(refusal) => say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } }),
        }
    }

    fn load(&mut self, seat: SeatId, fit: Fit) {
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return say(Said::Seat { seat, state: SeatState::Refused { why: "load of a seat never measured".into() } });
        };
        let source = match entry.phase {
            Phase::Measured { source } => source,
            phase => return self.keep(seat, Entry { phase, ..entry }, "load of a seat past measuring"),
        };
        let loaded = match &source {
            // Written where nothing else reads it, loaded, and removed: the shadow lives in memory, and
            // only a checkpoint makes it durable.
            ShadowSource::Fresh(fresh) => {
                let path = std::env::temp_dir().join(format!("continuum-shadow-{}.gguf", seat.0));
                let geometry = FreshGeometry { rank: fresh.rank, alpha: fresh.alpha, targets: &fresh.targets, seed: fresh.seed, top_layers: fresh.top_layers };
                if let Err(refusal) = self.model.write_fresh_shadow(&path, &geometry) {
                    return say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } });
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
                    Err(unplaced) => return say(Said::Seat { seat, state: SeatState::Refused { why: unplaced.to_string().into() } }),
                };
                Arc::new(Shadow { adapter: Arc::new(adapter), optimizer: entry.optimizer, recompute: true, walk: Walk::default(), storage })
            }
            Err(why) => return say(Said::Seat { seat, state: SeatState::Refused { why: why.into() } }),
        };
        let mind = mind_of(entry.mind);
        let measured = self.engine.attach_shadow(mind, &shadow).and_then(|()| match entry.kind {
            // Her continuous seat leases its optimizer alone: its step's graph is serving's arena, and the pace bounds
            // its rows (Fable, 2026-11-30). Interim: the fork measures an optimizer only inside a graph measure, so
            // this takes the optimizer rows of a 1x1 one and leases no workspace. Deleted when her shadow's moments
            // become blocks the block layer owns, sized from the shadow itself (MIND-PARTS §8c point 3).
            SeatKind::Continuous => {
                let (optimizer, _measured_not_leased) = self.engine.measure_shadow(mind, &shadow, entry.rows)?;
                Ok((optimizer, Vec::new(), entry.rows))
            }
            SeatKind::Trait => self.measure_within(mind, &shadow, entry.rows, fit),
        });
        // Off the context before the shadow can be dropped; if that is not confirmed, the engine
        // holds it until a release proves it off.
        if let Err(attached) = self.engine.detach_shadow(mind) {
            self.learning.seats.insert(seat, Entry { phase: Phase::Quarantined { shadow, retained: false }, ..entry });
            return say(Said::Seat { seat, state: SeatState::Quarantined { why: attached.to_string().into() } });
        }
        match measured {
            Ok((optimizer, workspace, rows)) => {
                let bytes = |role: llama::MemoryRole| optimizer.iter().chain(&workspace).filter(|row| row.role == role && !row.host).map(|row| row.bytes).sum::<u64>();
                continuum_base::probe!(class = "learning.seat.measured", persona = %entry.mind.0, reply_rows = rows.reply().get(), lesson_rows = rows.whole().get(),
                    optimizer_device = bytes(llama::MemoryRole::OptimizerStatic), workspace_required = bytes(llama::MemoryRole::SharedComputeRequired),
                    workspace_held = bytes(llama::MemoryRole::SharedComputeHeld),
                    host = optimizer.iter().chain(&workspace).filter(|row| row.host).map(|row| row.bytes).sum::<u64>(),
                    "what one learning step was measured to need, by role: where its memory goes");
                self.learning.seats.insert(seat, Entry { rows, phase: Phase::Loaded { shadow }, ..entry });
                say(Said::Seat { seat, state: SeatState::Loaded { optimizer, workspace, reply_rows: rows.reply(), lesson_rows: rows.whole() } });
            }
            Err(refusal) => {
                // Detached: the last reference goes before the trainer hears nothing remains.
                drop(shadow);
                say(Said::Seat { seat, state: SeatState::Refused { why: refusal.to_string().into() } });
            }
        }
    }

    /// Measure `shadow`'s optimizer and workspace for the most of `rows` that `fit` holds: the whole
    /// lesson when it fits, otherwise fewer lesson rows with her reply kept whole (each Learn then
    /// renders the lesson collapsed to them). Each probe is scaled down by the measured overshoot and
    /// is at most half the last, so the probes end by the reply alone, at most log2(whole / reply) + 1
    /// of them, each a dry run that allocates nothing. Past the fit with the reply alone, the seat is
    /// measured as it is: the trainer's hold decides between a wait and a defect.
    fn measure_within(&mut self, mind: MindId, shadow: &Shadow, rows: LessonRows, fit: Fit) -> Result<(Vec<llama::MemoryRow>, Vec<llama::MemoryRow>, LessonRows), continuum_persona_engine::residency::TierRefusal> {
        let mut rows = rows;
        loop {
            let (optimizer, workspace) = self.engine.measure_shadow(mind, shadow, rows)?;
            let reply = rows.reply();
            let whole = rows.whole().get();
            let smaller = fit.overshoot(&[&optimizer, &workspace]).filter(|_| whole > reply.get()).and_then(|over| {
                let scaled = (f64::from(whole) / over) as u32; // floor; an infinite overshoot is 0
                LessonRows::new(reply, std::num::NonZeroU32::new(scaled.min(whole / 2).max(reply.get()))?)
            });
            match smaller {
                Some(next) => rows = next,
                None => return Ok((optimizer, workspace, rows)),
            }
        }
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
        // Each piece timed on the engine thread, the stall a mover would take off it (UNIFIED-PAGING, "One
        // durable-block lifecycle"; Codex: the engine-thread stall and the total, reported apart).
        let began = std::time::Instant::now();
        let mut saved_at = None;
        let outcome = match self.learning.seats.get(&seat) {
            Some(Entry { mind, phase: Phase::Seated { shadow }, .. }) => match self.engine.save_shadow(mind_of(*mind), shadow, into, binding) {
                Ok(steps) => {
                    saved_at = Some(began.elapsed());
                    match keep_optimizer_block(shadow, &gene_block_path(&self.live, *mind, seat), into) {
                        Err(not_kept) => GenerationOutcome::Refused { why: not_kept.to_string().into() },
                        Ok(()) => GenerationOutcome::Saved { into: into.to_path_buf(), steps },
                    }
                }
                Err(refusal) => GenerationOutcome::Refused { why: refusal.to_string().into() },
            },
            _ => GenerationOutcome::Refused { why: "checkpoint of a seat not seated".into() },
        };
        let total = began.elapsed();
        continuum_base::probe!(class = "learning.checkpoint.timed", seat = %seat.0,
            saved = matches!(outcome, GenerationOutcome::Saved { .. }),
            save_shadow_us = saved_at.map(|at| at.as_micros() as u64),
            keep_block_us = saved_at.map(|at| total.saturating_sub(at).as_micros() as u64),
            engine_thread_us = total.as_micros() as u64,
            "a checkpoint's engine-thread time: settle and the adapter writes (save_shadow), then the optimizer block's flush and clone");
        say(Said::Generation { seat, outcome });
    }

    fn release(&mut self, seat: SeatId) {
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
                    return say(Said::Seat { seat, state: SeatState::Quarantined { why: attached.to_string().into() } });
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
            return say(Said::Seat { seat, state: SeatState::Quarantined { why: refusal.to_string().into() } });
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

    fn lesson(&mut self, lesson: Lesson, go_on: &mut dyn FnMut() -> bool) {
        let Lesson { seat, step, rendered, admission } = lesson;
        let refused = |why: String| say(Said::Step { seat, step, outcome: StepOutcome::Refused { why: why.into() } });
        let Some(entry) = self.learning.seats.remove(&seat) else {
            return refused("a lesson for a seat never seated".into());
        };
        let Entry { mind, optimizer, rows, phase, kind, committed } = entry;
        let shadow = match phase {
            Phase::Seated { shadow } if kind == SeatKind::Trait => shadow,
            // Her continuous seat learns from her prefill as she serves, never from a credit lesson: credit trains its
            // trait's seat (Fable, 2026-11-30: one shadow trains per step, and the step says which).
            phase @ Phase::Seated { .. } => {
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase, kind, committed });
                return refused("a credit lesson for her continuous seat: credit trains its trait's seat".into());
            }
            other => {
                self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase: other, kind, committed });
                return refused("a lesson for a seat not seated".into());
            }
        };
        // Taken out while she learns (binding her needs the whole driver); put back whatever happens.
        let (outcome, quarantined) = self.learn_seated(Seated { mind, rows, shadow: &shadow, rendered: &rendered }, admission, go_on);
        let phase = if quarantined.is_some() { Phase::Quarantined { shadow, retained: true } } else { Phase::Seated { shadow } };
        self.learning.seats.insert(seat, Entry { mind, optimizer, rows, phase, kind, committed });
        if let Some(why) = quarantined {
            say(Said::Seat { seat, state: SeatState::Quarantined { why } });
        }
        say(Said::Step { seat, step, outcome });
    }

    /// Bind her, attach her shadow, learn one rendered lesson, and take the shadow off: the step's
    /// outcome, and why the seat is quarantined when native code could not confirm her restoration or
    /// the shadow's detach.
    fn learn_seated(&mut self, seated: Seated<'_>, admission: Box<dyn ReplyAdmission>, go_on: &mut dyn FnMut() -> bool) -> (StepOutcome, Option<Arc<str>>) {
        let refused = |why: String| (StepOutcome::Refused { why: why.into() }, None);
        if let Err(unbound) = self.switch_to(seated.mind, false) {
            return refused(format!("she could not be bound to learn: {unbound}"));
        }
        let mind = mind_of(seated.mind);
        // native learning begins only when her state ends at the lesson's context: what she holds of it
        // is reused, the rest prefilled forward-only (no shadow, no gradient)
        match self.bring_to_lesson_context(seated.rendered) {
            Ok(()) => {}
            Err(Unbrought::WouldCut(cut)) => return (cut, None),
            Err(Unbrought::Refused(why)) => return refused(format!("she could not be brought to the lesson's context: {why}")),
        }
        // her history read where it lies (130k tokens is 520 KB): never cloned to be read; it now ends at
        // the lesson's context, so the reply is her reply rows alone and restores no tail (her next turn
        // rewinds to the checkpoint kept where her own history and the lesson part)
        let reply = match self.engine.active_mut() {
            Some(her) => reply_for(mind, her.parts().tokens.tokens(), seated.rendered),
            None => return refused("she was not bound after reaching the lesson's context".into()),
        };
        let Some(reply) = reply else {
            return refused("the lesson has no reply past its context".into());
        };
        // her workspace was sized for a reply and a lesson of these rows: a longer one on either is measured again
        let Some(lesson) = seated.rendered.rows() else {
            return refused("the lesson renders to no rows a seat can hold".into());
        };
        let reply_fits = u32::try_from(reply.tokens.len()).is_ok_and(|rows| rows <= seated.rows.reply().get());
        if !reply_fits || !seated.rows.holds(lesson) {
            return (StepOutcome::TooLong { need: lesson.whole() }, None);
        }
        let learned = match self.engine.attach_shadow(mind, seated.shadow) {
            Ok(()) => match self.engine.learn_active(seated.shadow, &reply, admission, go_on) {
                Ok(Finished::Learned { steps, loss, .. }) => (StepOutcome::Learned { steps, loss }, None),
                Ok(Finished::Unchanged { .. }) => (StepOutcome::Unchanged, None),
                Ok(Finished::Uncertain { steps, .. }) => (StepOutcome::Uncertain { steps }, None),
                Ok(Finished::Failed { refusal, .. }) => {
                    (StepOutcome::Refused { why: "her restoration was not confirmed: the seat is quarantined".into() }, Some(refusal.to_string().into()))
                }
                Err((refusal, _admission)) => refused(refusal.to_string()),
            },
            Err(refusal) => refused(refusal.to_string()),
        };
        match self.engine.detach_shadow(mind) {
            Ok(()) => learned,
            Err(attached) => (learned.0, Some(attached.to_string().into())),
        }
    }
}

impl Driver<'_, '_> {
    /// Her lesson's context, forward only: what she does not already hold of it is prefilled into her
    /// KV under her own genes with no shadow attached (plain KV, no gradient), after a checkpoint where
    /// her own history and the lesson part, so her next turn rewinds there. The step then trains only
    /// her reply against that KV, so its workspace is her reply against her context, never the whole
    /// lesson from scratch (the 5090, 2026-11-26: seats quoted 244 GB to 48.8 TB of workspace, a
    /// 100k-token lesson measured as a 100k-row training graph). Gradients do not reach the context's
    /// own keys and values: the frozen-prefix approximation that makes learning a small addition.
    fn bring_to_lesson_context(&mut self, rendered: &Rendered) -> Result<(), Unbrought> {
        let her = self.engine.active_mut().ok_or("she is not bound")?;
        let prefix = lesson_prefix(her.parts().tokens.tokens(), rendered)?;
        let LessonPrefix { shared, last_context } = prefix;
        // before anything of hers moves (Codex on #6286): a lesson of another context would cut her
        // whole history for its own
        if let Some(cut) = would_cut_her_context(her.parts().tokens.tokens(), prefix, rendered) {
            return Err(Unbrought::WouldCut(cut));
        }
        // a resumed mind's adapters are loaded again from the files kept with her blocks, so she learns
        // whether or not a turn of hers has handed them back (the M5, 2026-11-26)
        let genes = her.parts_mut().genome.held_or_loaded(self.model)?;
        let basis = her.parts().genome.clone();
        self.reposition_to_served_prefix(shared).map_err(|why| format!("she could not be brought to her held prefix: {why}"))?;
        if shared == last_context {
            return Ok(());
        }
        // what she holds past the shared prefix is not the lesson's: her history ends there
        self.record(|her| her.tokens.cut(shared)).map_err(|why| why.to_string())?;
        // a resume point where her history and the lesson part, for every model (a rewind needs one):
        // her KV must end exactly there when it is taken (the native rewind checks it). A hybrid's state
        // stands there after reposition; an attention-only mind's KV still runs past it, so her last
        // shared token is decoded again at its own position, which truncates her KV there (one token).
        if shared > 0 {
            if !self.model.has_recurrent_state() {
                let last = *rendered.tokens.get(shared - 1).ok_or("the shared prefix is past the lesson")?;
                let at = llama::Pos::try_from(shared - 1).map_err(|_| "a prefix past what a sequence can address".to_string())?;
                self.engine
                    .submit(continuum_persona_llama::Step { tokens: continuum_persona_llama::Tokens::One(last), from: at, logits_at_end: false, genes: Arc::clone(&genes), learns: None })
                    .map_err(|why| why.to_string())?;
                self.engine.settle().map_err(|why| why.to_string())?;
            }
            let history = &mut self.engine.active_mut().ok_or("she is not bound")?.parts_mut().tokens;
            if let Some(mut blocks) = history.capture_buffer(super::history::Boundary::Learned, shared) {
                if matches!(self.engine.checkpoint_active(&mut blocks), Ok(pos) if pos as usize + 1 == shared) {
                    self.record(|her| her.tokens.save(super::history::Boundary::Learned, blocks, shared, &basis)).map_err(|why| why.to_string())?;
                }
            }
        }
        let context: Arc<[i32]> = Arc::from(rendered.tokens.get(..last_context).ok_or("the lesson ends before its reply")?);
        let mut pos = shared;
        while pos < last_context {
            let end = last_context.min(pos + self.batch.get());
            let at = llama::Pos::try_from(pos).map_err(|_| "a lesson longer than a sequence can address".to_string())?;
            self.engine
                .submit(continuum_persona_llama::Step { tokens: continuum_persona_llama::Tokens::Span { of: Arc::clone(&context), from: pos, to: end }, from: at, logits_at_end: false, genes: Arc::clone(&genes), learns: None })
                .map_err(|why| why.to_string())?;
            self.engine.settle().map_err(|why| why.to_string())?;
            self.record(|her| her.tokens.append(&context[pos..end])).map_err(|why| why.to_string())?;
            pos = end;
        }
        Ok(())
    }
}

/// Why she was not brought to a lesson's context: the lesson would cut hers (a typed step outcome the
/// trainer holds the lesson off on, Cormac on #6286), or the engine refused a step of it.
enum Unbrought {
    WouldCut(StepOutcome),
    Refused(String),
}

impl From<String> for Unbrought {
    fn from(why: String) -> Self {
        Unbrought::Refused(why)
    }
}

impl From<&str> for Unbrought {
    fn from(why: &str) -> Self {
        Unbrought::Refused(why.to_string())
    }
}

/// How much of a lesson's context she holds: `shared` tokens of the `last_context` the lesson needs.
#[derive(Clone, Copy)]
struct LessonPrefix {
    shared: usize,
    last_context: usize,
}

/// What she holds of a lesson's context: the prefix ends one token before
/// her reply, so the reply's first token is sampled from a re-decoded context token.
fn lesson_prefix(held: &[i32], rendered: &Rendered) -> Result<LessonPrefix, &'static str> {
    let last_context = rendered.reply_from.checked_sub(1).ok_or("the lesson has no context before its reply")?;
    Ok(LessonPrefix { shared: common_prefix(held, &rendered.tokens).min(last_context), last_context })
}

/// The lesson's outcome when learning it on her own sequence would discard more of the `held` tokens
/// she holds than its reply replaces. A lesson holding her whole context (`shared == last_context`)
/// takes the existing restore path and is never refused here (Codex on #6286).
fn would_cut_her_context(held: &[i32], LessonPrefix { shared, last_context }: LessonPrefix, rendered: &Rendered) -> Option<StepOutcome> {
    if shared >= last_context {
        return None;
    }
    let discarded = held.len().saturating_sub(shared);
    let reply = rendered.tokens.len().saturating_sub(rendered.reply_from);
    (discarded > reply).then(|| StepOutcome::WouldCutHerContext { shared: shared as u64, held: held.len() as u64, reply: reply as u64 })
}

/// A seated lesson's inputs: whose, how long a lesson it was measured for, its shadow and its tokens.
struct Seated<'a> {
    mind: PersonaId,
    rows: LessonRows,
    shadow: &'a Shadow,
    rendered: &'a Rendered,
}

/// Her reply on her own sequence: from the longest prefix she holds of the lesson (never past the
/// token before her reply, whose label is the reply's first token), the lesson's tokens with a label
/// on every one whose next token is hers, and the tail she held past that prefix, restored after.
fn reply_for(mind: MindId, held: &[i32], rendered: &Rendered) -> Option<LearnReply> {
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
    Some(LearnReply { mind, n_cached: i32::try_from(n_cached).ok()?, tokens, labels, restore })
}

/// Whether a new seat of `kind` for `mind` would be her second continuous seat. She has one: her serving rows learn into
/// it (`learns_for`) and its committed steps are said from it (`say_committed`); two would split them (Codex's review: a
/// measured second seat answered say_committed while the seated one learned).
fn holds_continuous<'e>(seats: impl IntoIterator<Item = &'e Entry>, mind: PersonaId, kind: SeatKind) -> bool {
    kind == SeatKind::Continuous && seats.into_iter().any(|entry| entry.mind == mind && entry.kind == SeatKind::Continuous)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex's review of #6334): a second continuous seat for one mind, measured beside her seated one,
    // so her steps learned into one shadow and were said from the other. A trait seat beside it, or a continuous seat
    // for another mind, is still taken.
    #[test]
    fn a_mind_holds_one_continuous_seat() {
        let (her, him) = (PersonaId(uuid::Uuid::from_u128(1)), PersonaId(uuid::Uuid::from_u128(2)));
        let entry = |mind, kind| Entry {
            mind,
            optimizer: Optimizer::AdamW { learning_rate: 1e-4, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 },
            rows: LessonRows::new(std::num::NonZeroU32::MIN, std::num::NonZeroU32::MIN).expect("test: one row of one is a lesson"), // expect: a literal
            phase: Phase::Measured { source: ShadowSource::Generation(std::path::PathBuf::from("gen")) },
            kind,
            committed: 0,
        };
        let seats = [entry(her, SeatKind::Continuous)];
        assert!(holds_continuous(&seats, her, SeatKind::Continuous), "her second continuous seat is refused");
        assert!(!holds_continuous(&seats, her, SeatKind::Trait), "a trait seat beside it is taken");
        assert!(!holds_continuous(&seats, him, SeatKind::Continuous), "another mind's continuous seat is taken");
    }

    // what this catches (the M5, 2026-11-27 04:28Z): a lesson of another context cutting her whole held
    // history for its own (Aiko: 226,638 held, 1 shared, her next turn prefilled all of it), while a
    // lesson of her latest act, which replaces only her reply, still learns.
    #[test]
    fn a_lesson_may_discard_only_what_its_reply_replaces() {
        // through the caller's own prefix (capped one token before her reply), as bring_to_lesson_context
        // computes it (Codex and Cormac on #6286: the capped prefix once refused her own latest act)
        let check = |held: &[i32], lesson: &Rendered| {
            would_cut_her_context(held, lesson_prefix(held, lesson).expect("the lesson has a context"), lesson)
        };
        let context: Vec<i32> = (0..1_000).collect();
        let act: Vec<i32> = context.iter().copied().chain(5_000..5_200).collect();
        let latest = Rendered { tokens: act.clone(), reply_from: context.len() };
        // her latest act: she holds her context and her reply, the lesson is the same tokens
        assert_eq!(check(&act, &latest), None);
        // she holds only the context (her reply not yet held)
        assert_eq!(check(&context, &latest), None);
        // she holds a suffix past the lesson (a newer act of hers): the lesson's context is still hers whole
        let newer: Vec<i32> = act.iter().copied().chain(7_000..7_400).collect();
        assert_eq!(check(&newer, &latest), None);
        // an academy lesson sharing one token of her long history, with a 300-token reply
        let history: Vec<i32> = (0..226_638).collect();
        let academy: Vec<i32> = std::iter::once(0).chain(900_000..902_836).collect();
        let lesson = Rendered { tokens: academy, reply_from: 2_537 };
        assert_eq!(check(&history, &lesson), Some(StepOutcome::WouldCutHerContext { shared: 1, held: 226_638, reply: 300 }));
    }

    // what this catches: a reply that labels her context (teaching her what she was told), misses
    // her reply's first token, or restores anything but the exact tail she held.
    #[test]
    fn her_reply_learns_from_the_prefix_she_holds_and_restores_her_tail() {
        let rendered = Rendered { tokens: vec![1, 2, 3, 4, 50, 51], reply_from: 4 };
        let held = [1, 2, 9, 9];
        let reply = reply_for(mind_of(PersonaId(uuid::Uuid::nil())), &held, &rendered).expect("test: a reply");
        assert_eq!(reply.n_cached, 2, "learned from the prefix she holds");
        assert_eq!(reply.tokens, vec![3, 4, 50, 51]);
        assert_eq!(reply.labels, vec![Label::Unlabelled, Label::Target(50), Label::Target(51), Label::Unlabelled], "only her reply is a target");
        assert_eq!(reply.restore, vec![9, 9], "her exact tail comes back");
    }

    // what this catches: a lesson she already holds whole learned from past her reply's start, so
    // its first token would never be a target.
    #[test]
    fn a_lesson_she_holds_whole_still_learns_her_reply_from_its_first_token() {
        let rendered = Rendered { tokens: vec![1, 2, 3, 50], reply_from: 3 };
        let reply = reply_for(mind_of(PersonaId(uuid::Uuid::nil())), &[1, 2, 3, 50, 7], &rendered).expect("test: a reply");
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

/// Keep her optimizer block in the generation `into` as `optimizer.block` (MIND-PARTS §8c point 3): written through
/// to `live`, its file, then cloned (`std::fs::copy` is a clonefile on APFS: no bytes move). A generation seat starts
/// from that copy (`gene_block`). Called with the engine settled (`save_shadow`), so no step is writing the block.
/// Inline for the first receipt; the flush and the clone move to a mover that says Landed or Failed, so no mind waits
/// on the disk (UNIFIED-PAGING d3cdf5605), and a generation becomes a stamped clone of her blocks (78481b0de).
fn keep_optimizer_block(shadow: &Shadow, live: &std::path::Path, into: &std::path::Path) -> Result<(), BlockNotKept> {
    match shadow.flush_optimizer().map_err(|source| BlockNotKept::Flush { live: live.to_path_buf(), source })? {
        llama::Flushed::NoBlock => Ok(()), // native code holds her state: no file to keep
        llama::Flushed::Written => std::fs::copy(live, into.join("optimizer.block"))
            .map(|_| ())
            .map_err(|source| BlockNotKept::Clone { live: live.to_path_buf(), source }),
    }
}

/// Why a generation could not keep her optimizer block: the generation is refused, never saved without it.
#[derive(Debug, thiserror::Error)]
enum BlockNotKept {
    #[error("her optimizer block {} could not be written through", .live.display())]
    Flush { live: std::path::PathBuf, #[source] source: std::io::Error },
    #[error("her optimizer block {} could not be kept in the generation", .live.display())]
    Clone { live: std::path::PathBuf, #[source] source: std::io::Error },
}
