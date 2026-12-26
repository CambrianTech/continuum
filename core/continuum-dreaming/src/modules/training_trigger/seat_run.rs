//! One seat's life on the persona engine, as the trainer drives it through [`LearnPort`]
//! (IN-PROCESS-LEARNING.md L3, card 28aac827).
//!
//! The trainer TELLS and never awaits: each call here queues one [`Learning`] and returns. What the
//! engine made of it arrives later on [`LEARNING_SAID`], and [`SeatRun::hear`] turns each [`Said`]
//! about this seat into what the trainer must do next ([`Heard`]). The order is the engine's: Measure,
//! Load once the trainer leased the measured weights, Seat once it leased the loaded shadow's
//! optimizer and workspace, then Learn and Checkpoint at the trainer's cadence, then Release.
//!
//! The trainer owns every lease guard and the commands carry only non-owning views of them. The seat
//! holds its guards until the engine proves its memory released ([`Heard::Released`]) or refuses with
//! nothing held; a quarantined seat keeps them (Codex on #6254).
//!
//! What it learned is volatile until a generation holding it is saved: [`SeatRun::checkpoint`]
//! snapshots the positions learned so far, and the [`Heard::Saved`] that answers it hands them back,
//! so the journal's cursor moves only with a saved generation. A checkpoint the engine refused hands
//! them back as [`Heard::Unsaved`], still volatile.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;

use uuid::Uuid;

use super::durable::Position;
use crate::inference::learning::{
    Basis, Fit, GenerationOutcome, Keeps, KeptWalk, Learn, LearnPort, Learning, Lesson, Measure, MemoryRow, OptimizerLease, OptimizerStart, Plan, ReplyAdmission, Said,
    Seat, SeatId, SeatState, StepId, StepOutcome, TileLine, Unavailable,
};

/// Where the seat stands, as the engine last said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Measure was told; its weights have not come back.
    Measuring,
    /// Its weights were measured: the trainer leases them, then loads.
    Measured,
    /// Load was told under the weights lease.
    Loading,
    /// Loaded: the trainer leases its optimizer and workspace, then seats.
    Loaded,
    /// Seat was told under those leases.
    Seating,
    Seated,
    /// Release was told.
    Releasing,
    /// The engine holds it until it proves its memory released: its guards stay held.
    Quarantined,
    /// Released, or refused with nothing held: its guards are dropped and nothing more is told.
    Gone,
}

/// What the trainer does after the engine said something about this seat.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Heard {
    /// Not measured yet: the engine measures it at her first turn. Nothing is held for it until then.
    AwaitsHerTurn,
    /// Lease the shadow's `weights` off the engine thread, then [`SeatRun::load`] under it.
    LeaseWeights(Vec<MemoryRow>),
    /// Lease its `optimizer` and its `workspace` (sized for the lesson rows the seat keeps), then
    /// [`SeatRun::seat`] under them.
    LeaseSeat { optimizer: Vec<MemoryRow>, workspace: Vec<MemoryRow> },
    /// Seated: lessons may be learned. `optimizer` says whether its moments came back.
    Seated { optimizer: OptimizerStart },
    /// `position`'s lesson committed `steps`: it is learned, volatile until a generation holds it.
    Learned { position: Position, steps: u64, loss: Option<f64> },
    /// `position`'s lesson committed nothing: it may be told again.
    Again { position: Position },
    /// `position`'s lesson is longer than the seat was measured for (it needs `need` tokens). The
    /// trainer checkpoints what the seat learned and commits it on [`Heard::Saved`], then releases
    /// the seat and measures a new one sized for that lesson, so nothing learned is replayed and the
    /// long lesson stays pending (Codex on #6255).
    TooLong { position: Position, need: std::num::NonZeroU32 },
    /// A lesson was refused (the shadow is as it was): the bucket defers.
    StepRefused { position: Position, why: Arc<str> },
    /// The shadow's effects are uncertain: Release was told and its volatile progress is dropped.
    Uncertain,
    /// A generation was written into `into` holding `positions` and `steps` optimizer steps: the
    /// trainer writes its manifest and commits it, and the journal's cursor moves to them.
    Saved { into: PathBuf, steps: u64, positions: Vec<Position> },
    /// A checkpoint was refused: `positions` stay volatile and a later checkpoint publishes them.
    Unsaved { why: Arc<str>, positions: Vec<Position> },
    /// Refused: the engine holds nothing for it, and its guards are dropped.
    NotSeated { why: Arc<str> },
    /// The last Load, Seat or Release was not applied (out of order, repeated, or a retain native
    /// code refused): the seat is where it was, holding what it held.
    Kept { why: Arc<str> },
    /// Quarantined: the engine holds it until it proves its memory released, so every guard stays
    /// held until it says [`Heard::Released`] (Codex on #6254).
    Quarantined { why: Arc<str> },
    /// Released: native code freed its memory and its guards are dropped.
    Released,
    /// Its optimizer was paged out and it is still seated: `resident` bytes of it remain, as the OS measured.
    Demoted { resident: u64 },
}

/// Why the trainer could not tell this seat something now.
#[derive(Debug)]
pub(crate) enum NotTold {
    /// No engine took it: the command came back and its guards dropped with it.
    NoEngine,
    /// The seat is not where this command belongs (not seated, or a lesson is already in flight).
    OutOfOrder(&'static str),
}

impl std::fmt::Display for NotTold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotTold::NoEngine => write!(f, "no engine took the command"),
            NotTold::OutOfOrder(what) => write!(f, "out of order: {what}"),
        }
    }
}

impl From<Unavailable> for NotTold {
    fn from(_returned: Unavailable) -> Self {
        NotTold::NoEngine // the returned command, and every guard in it, drops here
    }
}

/// What of a lesson crosses a stop: the walk an earlier stop kept for it, with the shadow it is told on, and the memory
/// its own frontier is kept in.
#[derive(Default)]
pub(crate) struct Across {
    pub(crate) kept: Option<(KeptWalk, Basis)>,
    pub(crate) keeps: Option<Keeps>,
}

/// One seat the trainer drives.
pub(crate) struct SeatRun<G> {
    seat: SeatId,
    phase: Phase,
    /// Where the seat stood before its last Load, Seat or Release: a Kept answer returns it there.
    before: Phase,
    /// The lesson told and not yet answered: one at a time per seat.
    in_flight: Option<(StepId, Position)>,
    /// What each submission has learned since the newest saved generation: volatile.
    progress: HashMap<Uuid, u32>,
    /// The positions each told Checkpoint holds, oldest first: a Generation answers the oldest.
    checkpoints: VecDeque<Vec<Position>>,
    /// The leases the engine's views draw on: the weights' from Load, the optimizer's and the
    /// workspace's from Seat. Dropped only when the engine proves nothing of the seat remains.
    guards: Vec<G>,
    /// The workspace's lease, from Seat: each lesson's admission is a view over it. Held and
    /// dropped with the other guards.
    workspace: Option<G>,
    /// What the engine loaded the seat for.
    loaded: Option<LoadedFor>,
}

/// The lesson rows a seat was loaded within (every Learn renders its lesson within them), the tile of its reply it was
/// priced at, and what a tile's workspace takes at every size (each lesson's is sized by it from what its lease holds).
#[derive(Clone, Copy)]
struct LoadedFor {
    within: std::num::NonZeroU32,
    tile: std::num::NonZeroU32,
    workspace: TileLine,
}

impl<G: Send> SeatRun<G> {
    /// Measure the seat `measure` names: the first thing told for it.
    pub(crate) fn measure(port: &dyn LearnPort, measure: Measure) -> Result<Self, NotTold> {
        let seat = measure.seat;
        port.tell(Learning::Measure(measure))?;
        Ok(Self { seat, phase: Phase::Measuring, before: Phase::Measuring, in_flight: None, progress: HashMap::new(), checkpoints: VecDeque::new(), guards: Vec::new(), workspace: None, loaded: None })
    }

    /// Whether a lesson can be told now: seated, none in flight.
    pub(crate) fn ready(&self) -> bool {
        self.phase == Phase::Seated && self.in_flight.is_none()
    }

    /// The workspace lease each lesson's admission is a view over, once seated.
    pub(crate) fn workspace(&self) -> Option<&G> {
        self.workspace.as_ref()
    }

    /// The workspace lease, to settle a shrink its holder deferred to a lesson boundary.
    pub(crate) fn workspace_mut(&mut self) -> Option<&mut G> {
        self.workspace.as_mut()
    }

    /// What a tile's workspace takes at every size, once loaded: what the elastic lease is declared from.
    pub(crate) fn tile_line(&self) -> Option<TileLine> {
        self.loaded.map(|loaded| loaded.workspace)
    }

    /// What each submission has learned since the newest saved generation.
    pub(crate) fn progress(&self) -> &HashMap<Uuid, u32> {
        &self.progress
    }

    /// Load the measured shadow under `weights`, the lease the trainer took for its measured weights,
    /// its optimizer and workspace measured within `fit`.
    /// Not told, the guard drops here: nothing was allocated under it.
    pub(crate) fn load(&mut self, port: &dyn LearnPort, weights: G, fit: Fit) -> Result<(), NotTold> {
        if self.phase != Phase::Measured {
            return Err(NotTold::OutOfOrder("load before its weights were measured"));
        }
        port.tell(Learning::Load { seat: self.seat, fit })?;
        self.guards.push(weights);
        self.told(Phase::Loading);
        Ok(())
    }

    /// Measure the loaded shadow again within a smaller `fit`: what it measured did not lease beside what others took
    /// since, and a smaller tile of her reply learns the same step. `None` when its tile is one row already: a smaller
    /// fit cannot shrink it, and the seat waits for its memory instead.
    pub(crate) fn refit(&mut self, port: &dyn LearnPort, fit: Fit) -> Option<Result<(), NotTold>> {
        if self.phase != Phase::Loaded || self.loaded.is_none_or(|loaded| loaded.tile.get() == 1) {
            return None;
        }
        Some(port.tell(Learning::Load { seat: self.seat, fit }).map_err(NotTold::from).map(|()| self.told(Phase::Loading)))
    }

    /// Seat the loaded shadow under its `optimizer` and `workspace` leases, with `lease` the engine's
    /// non-owning view of the optimizer's.
    pub(crate) fn seat(&mut self, port: &dyn LearnPort, lease: Box<dyn OptimizerLease>, optimizer: G, workspace: G) -> Result<(), NotTold> {
        if self.phase != Phase::Loaded {
            return Err(NotTold::OutOfOrder("seat before its shadow was loaded"));
        }
        port.tell(Learning::Seat(Seat { seat: self.seat, lease }))?;
        self.guards.push(optimizer);
        self.workspace = Some(workspace);
        self.told(Phase::Seating);
        Ok(())
    }

    /// Learn the lesson at `position` (the example `position.learned` of its submission).
    /// `held` is what her elastic workspace holds now, which the lesson's tile is sized from; `None` when no lease of
    /// hers varies, and the tile is the one she was priced at.
    pub(crate) fn learn(&mut self, port: &dyn LearnPort, position: Position, lesson: Lesson, held: Option<u64>, admission: Box<dyn ReplyAdmission>, across: Across) -> Result<StepId, NotTold> {
        if !self.ready() {
            return Err(NotTold::OutOfOrder("a lesson while not seated or another is in flight"));
        }
        let step = StepId(Uuid::new_v4());
        let Some(LoadedFor { within, tile, workspace }) = self.loaded else { return Err(NotTold::OutOfOrder("a lesson before the seat was loaded")) };
        let tile = match held {
            Some(held) => workspace.rows_within(held),
            None => tile,
        };
        let Across { kept, keeps } = across;
        // a kept walk runs under its own plan, which this seat must hold: the rows it was loaded within, and no larger tile
        let plan = match kept.filter(|(walk, _)| walk.frontier().within == within && walk.frontier().tile <= tile) {
            Some((from, shadow)) => Plan::Resume { from, shadow },
            None => Plan::Priced { tile, within },
        };
        port.tell(Learning::Learn(Learn { seat: self.seat, step, lesson, plan, admission, keeps }))?;
        self.in_flight = Some((step, position));
        Ok(step)
    }

    /// Save what was learned since the newest generation into the directory `into` (the trainer's:
    /// the engine writes the adapter and its optimizer state there, bound to `binding`). `false` when
    /// there is nothing to save.
    pub(crate) fn checkpoint(&mut self, port: &dyn LearnPort, into: PathBuf, binding: Arc<str>) -> Result<bool, NotTold> {
        // with a lesson in flight the engine would save weights holding it while the positions
        // snapshot misses it, and a recovery would learn it twice (Codex on c22b747e5)
        if !self.ready() {
            return Err(NotTold::OutOfOrder("a checkpoint while not seated or with a lesson in flight"));
        }
        if self.progress.is_empty() {
            return Ok(false);
        }
        port.tell(Learning::Checkpoint { seat: self.seat, into, binding })?;
        self.checkpoints.push_back(self.positions());
        Ok(true)
    }

    /// Let the seat go.
    pub(crate) fn release(&mut self, port: &dyn LearnPort) -> Result<(), NotTold> {
        if matches!(self.phase, Phase::Releasing | Phase::Gone) {
            return Ok(());
        }
        port.tell(Learning::Release { seat: self.seat })?;
        self.told(Phase::Releasing);
        Ok(())
    }

    fn positions(&self) -> Vec<Position> {
        let mut positions: Vec<Position> = self.progress.iter().map(|(submission, learned)| Position { submission: *submission, learned: *learned }).collect();
        positions.sort_by_key(|position| position.submission);
        positions
    }

    /// What the trainer does now that the engine said `said`. `None` when it is about another seat,
    /// or answers nothing this seat told (a step it does not hold).
    pub(crate) fn hear(&mut self, port: &dyn LearnPort, said: &Said) -> Option<Heard> {
        match said {
            Said::Seat { seat, state } if *seat == self.seat => Some(self.seat_said(port, state)),
            Said::Step { seat, step, outcome } if *seat == self.seat => self.step_said(port, *step, outcome),
            Said::Generation { seat, outcome } if *seat == self.seat => self.generation_said(outcome),
            _ => None,
        }
    }

    fn seat_said(&mut self, port: &dyn LearnPort, state: &SeatState) -> Heard {
        match state {
            // told and not answered: the seat stays where it is, and its Measured is still to come
            SeatState::AwaitsHerTurn => Heard::AwaitsHerTurn,
            SeatState::Measured { weights } => {
                self.phase = Phase::Measured;
                Heard::LeaseWeights(weights.clone())
            }
            SeatState::Loaded { price, workspace, lesson_rows } => {
                self.phase = Phase::Loaded;
                self.loaded = Some(LoadedFor { within: *lesson_rows, tile: price.tile, workspace: *workspace });
                Heard::LeaseSeat { optimizer: price.optimizer.clone(), workspace: price.workspace.clone() }
            }
            SeatState::Seated { optimizer } => {
                self.phase = Phase::Seated;
                Heard::Seated { optimizer: *optimizer }
            }
            // the engine holds nothing for it: its guards go
            SeatState::Refused { why } => {
                self.gone();
                Heard::NotSeated { why: Arc::clone(why) }
            }
            // the engine has not proved its memory released: every guard stays until it says Released
            // not applied: the seat is where it was and holds what it held
            SeatState::Kept { why } => {
                self.phase = self.before;
                Heard::Kept { why: Arc::clone(why) }
            }
            SeatState::ReleaseRefused { why } => {
                // Only the answer to Release permits another explicit attempt.
                if self.phase == Phase::Releasing {
                    self.phase = Phase::Quarantined;
                }
                Heard::Quarantined { why: Arc::clone(why) }
            }
            SeatState::Quarantined { why } => {
                if !matches!(self.phase, Phase::Releasing | Phase::Gone) {
                    self.phase = Phase::Quarantined;
                }
                // The engine reports quarantine before the refused step. Once its id is
                // cleared that reply cannot drive release. Ask once through the uncertain
                // path, retaining every guard until Released.
                if self.in_flight.take().is_some() {
                    return self.uncertain(port);
                }
                Heard::Quarantined { why: Arc::clone(why) }
            }
            SeatState::Released => {
                self.gone();
                Heard::Released
            }
            SeatState::Demoted { resident } => {
                self.phase = Phase::Seated;
                Heard::Demoted { resident: *resident }
            }
        }
    }

    fn step_said(&mut self, port: &dyn LearnPort, step: StepId, outcome: &StepOutcome) -> Option<Heard> {
        let (told, position) = self.in_flight?;
        if told != step {
            return None;
        }
        self.in_flight = None;
        Some(match outcome {
            StepOutcome::Learned { steps, loss } => {
                // a non-finite loss is a poisoned update: never counted, never saved (Codex on 5f26871bc)
                if loss.is_some_and(|loss| !loss.is_finite()) {
                    return Some(self.uncertain(port));
                }
                let learned = position.learned.saturating_add(1);
                let held = self.progress.entry(position.submission).or_default();
                *held = (*held).max(learned);
                Heard::Learned { position, steps: steps.get(), loss: *loss }
            }
            StepOutcome::Unchanged => Heard::Again { position },
            StepOutcome::TooLong { need } => Heard::TooLong { position, need: *need },
            StepOutcome::Uncertain { .. } => self.uncertain(port),
            StepOutcome::Refused { why } => Heard::StepRefused { position, why: Arc::clone(why) },
        })
    }

    /// Effects uncertain: nothing it learned is kept or saved, and it is let go.
    fn uncertain(&mut self, port: &dyn LearnPort) -> Heard {
        self.progress.clear();
        self.checkpoints.clear();
        // An undelivered Release proves nothing about the engine that holds the shadow (no routing
        // port is not a dropped seat): its guards stay in custody, quarantined, until a Release is
        // told and answered (Codex on c22b747e5).
        if self.release(port).is_err() {
            self.phase = Phase::Quarantined;
        }
        Heard::Uncertain
    }

    fn generation_said(&mut self, outcome: &GenerationOutcome) -> Option<Heard> {
        let positions = self.checkpoints.pop_front()?;
        Some(match outcome {
            GenerationOutcome::Saved { into, steps } => {
                // what this generation holds is no longer volatile; anything learned after it stays
                for saved in &positions {
                    if self.progress.get(&saved.submission).is_some_and(|learned| *learned <= saved.learned) {
                        self.progress.remove(&saved.submission);
                    }
                }
                Heard::Saved { into: into.clone(), steps: *steps, positions }
            }
            GenerationOutcome::Refused { why } => Heard::Unsaved { why: Arc::clone(why), positions },
        })
    }

    /// A seat command was told: the seat moves to `next`, and a Kept answer returns it.
    fn told(&mut self, next: Phase) {
        self.before = self.phase;
        self.phase = next;
    }

    /// Nothing of the seat remains on the engine: its guards drop.
    fn gone(&mut self) {
        self.phase = Phase::Gone;
        self.in_flight = None;
        self.guards.clear();
        self.workspace = None;
    }

    /// How many lease guards the seat holds.
    #[cfg(test)]
    fn held(&self) -> usize {
        self.guards.len() + usize::from(self.workspace.is_some())
    }
}
#[cfg(test)]
mod tests;
