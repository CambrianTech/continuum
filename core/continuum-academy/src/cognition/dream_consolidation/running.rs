//! The dream passes running now, at most one per mind, and why each ended.
//!
//! A pass runs as long as its generations need and her [`Stay`] lasts; no clock ends it. Her
//! departure drops its request inside its own task. Each pass says one start and one end: an end it
//! did not reach (its task aborted with the region, or unwound) is said by its permit's drop.
//!
//! A pass that ended [`PassEnd::Incomplete`] keeps what it was asked ([`Kept`]). The same material is
//! asked again only once it changes, or once what refused it comes back ([`Until`]); never because a
//! tick came round. Pending review boundaries stay in their durable ledger throughout.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::watch;
use tokio::task::JoinSet;
use uuid::Uuid;

use super::lifetime::{Hosting, Stay};
use super::DistillError;
use crate::inference::in_process_engine::ReadyEngine;
use crate::ai::inference_error::{InferenceError, TierKind};
use crate::inference::backends::persona_scheduler::Incarnation;

/// The newest engine that became ready, or `None` where no in-process engine is owned.
pub type EngineReady = Option<watch::Receiver<Option<ReadyEngine>>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PassKind {
    /// Her fresh episodes distilled into facts.
    Consolidation,
    /// Her oldest beliefs reviewed.
    Review,
    /// Lessons other minds taught her handed to training.
    Received,
}

/// Why a pass left material undigested.
#[derive(Debug)]
pub(super) enum Unfinished {
    /// Her distillation could not be produced.
    Undistilled(DistillError),
    /// The fact was produced and her memory did not take it.
    Unadmitted,
    /// Her fact was admitted and the row of her digested episodes was not written: they stay fresh.
    Unrecorded,
    /// The generation listed none of the beliefs it was handed, so it judged none.
    Unlisted,
    /// Neither the served engine nor her adapter says how much one generation can read.
    NoWindow,
    /// The training command did not take her received lessons.
    Undispatched,
}

impl Unfinished {
    /// Its name for a receipt: a refusal's own text can hold what she wrote.
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Undistilled(DistillError::NoSources) => "no_sources",
            Self::Undistilled(DistillError::Inference(refused)) => refused.name(),
            Self::Undistilled(DistillError::EmptyDistillation) => "empty",
            Self::Undistilled(DistillError::Unreadable(_)) => "unreadable",
            Self::Undistilled(DistillError::Unmeasured) => "unmeasured",
            Self::Undistilled(DistillError::Schema(_)) => "schema",
            Self::Unadmitted => "unadmitted",
            Self::Unrecorded => "unrecorded",
            Self::NoWindow => "no_window",
            Self::Unlisted => "unlisted",
            Self::Undispatched => "undispatched",
        }
    }
}

/// How a pass ended.
#[derive(Debug)]
pub(super) enum PassEnd {
    Finished,
    Incomplete(Unfinished),
    /// Her stay ended first: its request was dropped.
    Departed,
    /// Its task ended without reaching an end of its own.
    Stopped,
}

impl PassEnd {
    fn name(&self) -> &'static str {
        match self {
            Self::Finished => "finished",
            Self::Incomplete(why) => why.name(),
            Self::Departed => "departed",
            Self::Stopped => "stopped",
        }
    }
}

/// What a pass was asked: her undigested episodes and the review boundaries it would finish.
#[derive(Debug, Clone, Default)]
pub(super) struct Asked {
    pub(super) fresh: HashSet<Uuid>,
    pub(super) boundaries: HashSet<Uuid>,
}

impl Asked {
    fn covers(&self, now: &Asked) -> bool {
        now.fresh.is_subset(&self.fresh) && now.boundaries.is_subset(&self.boundaries)
    }
}

/// What must change before the same material is asked again.
pub(super) enum Until {
    /// Only the material itself: asking the same again meets the same answer.
    Asked,
    /// A replacement engine or fresh evidence that this engine can answer again.
    Engine { ready: watch::Receiver<Option<ReadyEngine>>, after: Option<Incarnation>, service: Option<ReadyEngine> },
    /// Room where the refusal was.
    Room { bytes: u64, tier: TierKind, consumer: &'static str },
}

impl Until {
    /// `engine` and `after`: the ready watch, and the engine that was ready when the pass began.
    pub(super) fn of(why: &Unfinished, engine: &EngineReady, after: Option<Incarnation>) -> Self {
        let service_returns = || match engine {
            Some(ready) => Self::Engine {
                ready: ready.clone(), // cold: a failed pass, its own receiver
                after,
                service: ready.borrow().as_ref().map(ReadyEngine::since_now),
            },
            None => Self::Asked, // no engine owner to hear from: unknown, never read as recovered
        };
        let refused = match why {
            Unfinished::NoWindow => return service_returns(),
            Unfinished::Undistilled(DistillError::Inference(refused)) => refused,
            Unfinished::Undistilled(_) | Unfinished::Unadmitted | Unfinished::Unrecorded | Unfinished::Unlisted | Unfinished::Undispatched => return Self::Asked,
        };
        match refused {
            InferenceError::NoPlace { bytes, tier, consumer } => Self::Room { bytes: *bytes as u64, tier: *tier, consumer: *consumer },
            InferenceError::Unavailable(_) | InferenceError::Transient(_) | InferenceError::StreamCut { .. } => service_returns(),
            InferenceError::ContextExceeded { .. }
            | InferenceError::Protocol(_)
            | InferenceError::TailToolsUnreachable { .. }
            | InferenceError::AdmissionUncounted { .. }
            | InferenceError::GrantChanged { .. }
            | InferenceError::ThinkUnenforceable { .. }
            | InferenceError::FormatUnenforceable { .. }
            | InferenceError::ReadingUncarried
            | InferenceError::SightUncarried { .. }
            | InferenceError::ContinuationLost(_)
            | InferenceError::Sampler(_)
            | InferenceError::GeneUnloadable(_)
            | InferenceError::CallOwed(_) => Self::Asked,
        }
    }

    /// Whether more of the same pass would meet the same refusal: its engine or its room is gone.
    pub(super) fn dependency(why: &DistillError) -> bool {
        matches!(
            why,
            DistillError::Inference(InferenceError::NoPlace { .. } | InferenceError::Unavailable(_) | InferenceError::Transient(_) | InferenceError::StreamCut { .. })
        )
    }

    /// Ready once it has come back; never, when only the material can change it.
    async fn back(self) {
        match self {
            Self::Asked => {}
            Self::Engine { mut ready, after, service } => {
                tokio::select! {
                    Ok(_) = ready.wait_for(|now| now.as_ref().map(|engine| engine.incarnation) > after) => return,
                    () = async {
                        match service {
                            Some(engine) => engine.answered().await,
                            None => std::future::pending().await,
                        }
                    } => return,
                }
            }
            Self::Room { bytes, tier, consumer } => {
                if let Some(daemon) = continuum_kernel::resources::ResourceDaemon::global() {
                    let mut board = daemon.subscribe();
                    loop {
                        // Marked seen before the read, so a release between the two still wakes the wait.
                        board.borrow_and_update();
                        if continuum_kernel::resources::topology::room_for(&daemon, consumer, tier, bytes) {
                            return;
                        }
                        if board.changed().await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
        std::future::pending::<()>().await
    }
}

/// What her last pass was asked and could not finish.
struct Kept {
    pass: Uuid,
    stay: Uuid,
    asked: Asked,
    /// Dropped with this entry, which ends the wait of the pass that kept it.
    _wait: Hosting,
}

/// Shared by the region and each pass's permit; the tasks are the region's alone, so dropping it ends them.
#[derive(Default)]
struct Minds {
    /// The pass running for each mind.
    running: HashMap<Uuid, Uuid>,
    kept: HashMap<Uuid, Kept>,
}

/// The owner of every dream pass.
pub(super) struct Passes {
    minds: Arc<Mutex<Minds>>,
    tasks: Mutex<JoinSet<()>>,
    engine: EngineReady,
    /// Whether the node is stopping: the door every resident turn is admitted through, read here too.
    stopping: fn() -> bool,
}

impl Passes {
    pub(super) fn new(engine: EngineReady) -> Self {
        Self { minds: Arc::default(), tasks: Mutex::new(JoinSet::new()), engine, stopping: crate::cognition::turn_ingress::is_closing }
    }

    /// These passes behind `stopping` in place of the process's stop door, which a test cannot close for itself alone.
    #[cfg(test)]
    pub(super) fn behind(mut self, stopping: fn() -> bool) -> Self {
        self.stopping = stopping;
        self
    }

    /// The one pass `persona` may run now, through selection and inference; `None` while one runs, and once the
    /// node is stopping: a pass admitted then asks an engine that is handing its minds over, so its generations only
    /// queue and end unanswered (the M5, 2027-01-01 13:54Z: four, during a 232 s stop). What it would have asked
    /// stays where it is: a pass records what it reviewed only as it finishes, so the next core asks it.
    pub(super) fn admit(&self, persona: Uuid, stay: Stay) -> Option<Permit> {
        if (self.stopping)() {
            return None;
        }
        let pass = Uuid::now_v7();
        let mut minds = self.minds.lock();
        if minds.running.contains_key(&persona) {
            return None;
        }
        minds.running.insert(persona, pass);
        Some(Permit { minds: Arc::clone(&self.minds), persona, pass, stay, begun: None, end: PassEnd::Stopped })
    }

    pub(super) fn any(&self) -> bool {
        !self.minds.lock().running.is_empty()
    }

    /// Whether `permit`'s mind was already asked all of `asked` in this stay, and nothing it waits on came back.
    pub(super) fn kept(&self, permit: &Permit, asked: &Asked) -> bool {
        self.minds.lock().kept.get(&permit.persona).is_some_and(|kept| kept.stay == permit.stay.id() && kept.asked.covers(asked))
    }

    /// Run `work` as `permit`'s pass, ended by her departure. Should it end incomplete, `asked` is not asked
    /// again until it changes or its dependency comes back; `None` for a pass with its own pacing.
    pub(super) fn launch(&self, mut permit: Permit, kind: PassKind, asked: Option<Asked>, work: impl Future<Output = PassEnd> + Send + 'static) {
        let engine = self.engine.clone(); // cold: once a pass, its own receiver
        // Read before the pass asks anything: an engine that replaces this one during it is already "later".
        let after = engine.as_ref().and_then(|ready| ready.borrow().as_ref().map(|engine| engine.incarnation));
        permit.begin(kind);
        let mut tasks = self.tasks.lock();
        while tasks.try_join_next().is_some() {} // ended passes: each said its own end
        tasks.spawn(async move {
            let mut stay = permit.stay.clone(); // cold: once a pass
            let end = tokio::select! {
                biased;
                () = stay.over() => PassEnd::Departed,
                end = work => end,
            };
            let waits = match (&end, asked) {
                (PassEnd::Incomplete(why), Some(asked)) => Some((permit.keep(asked), Until::of(why, &engine, after))),
                (PassEnd::Incomplete(_), None) | (PassEnd::Finished | PassEnd::Departed | PassEnd::Stopped, _) => None,
            };
            let (minds, persona, pass) = (Arc::clone(&permit.minds), permit.persona, permit.pass);
            permit.end = end;
            drop(permit); // the pass is over: what follows only waits
            let Some((mut replaced, until)) = waits else { return };
            tokio::select! {
                () = stay.over() => {}
                () = replaced.over() => {}
                () = until.back() => {}
            }
            let mut minds = minds.lock();
            if minds.kept.get(&persona).is_some_and(|kept| kept.pass == pass) {
                minds.kept.remove(&persona);
            }
        });
    }
}

/// One mind's place among the running passes, given up on every path, and the one voice of its end.
pub(super) struct Permit {
    minds: Arc<Mutex<Minds>>,
    persona: Uuid,
    pass: Uuid,
    stay: Stay,
    begun: Option<(PassKind, tokio::time::Instant)>,
    /// `Stopped` until its pass reaches an end.
    end: PassEnd,
}

impl Permit {
    pub(super) fn id(&self) -> Uuid { self.pass }

    fn begin(&mut self, kind: PassKind) {
        self.begun = Some((kind, tokio::time::Instant::now()));
        match kind {
            // Asked anew: what the last consolidation waited on no longer decides.
            PassKind::Consolidation => drop(self.minds.lock().kept.remove(&self.persona)),
            // Another kind of pass answers nothing the kept one was asked.
            PassKind::Review | PassKind::Received => {}
        }
        continuum_base::probe!(class = "dream.pass.started", persona = %self.persona, pass = %self.pass, stay = %self.stay.id(), kind = ?kind,
            "a dream pass runs until it ends or her stay does");
    }

    /// Keep what this pass left undigested; the answer is over once another pass replaces it.
    fn keep(&self, asked: Asked) -> Stay {
        let wait = Hosting::begin();
        let replaced = wait.stay();
        self.minds.lock().kept.insert(self.persona, Kept { pass: self.pass, stay: self.stay.id(), asked, _wait: wait });
        replaced
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        if let Some((kind, begun)) = self.begun {
            continuum_base::probe!(class = "dream.pass.ended", persona = %self.persona, pass = %self.pass, stay = %self.stay.id(), kind = ?kind,
                end = self.end.name(), ran_ms = begun.elapsed().as_millis() as u64, "the pass's one end");
        }
        let mut minds = self.minds.lock();
        if minds.running.get(&self.persona) == Some(&self.pass) {
            minds.running.remove(&self.persona);
        }
    }
}
