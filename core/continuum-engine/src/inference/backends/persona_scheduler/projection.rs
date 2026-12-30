//! One projector per engine incarnation. The lane lends its layout once.
//! Only the ordinary submission queue can make a projected turn runnable.
use crate::ai::inference_error::InferenceError;
use super::{
    visual_input::VisualInput, GenerationRequest, Prompt, SchedulerError, Seams, Submission,
    TokenEvent, TurnRequest,
};
use continuum_flow::{dataflow::OwnerId, PushError, Qos};
use continuum_kernel::resources::topology::Topology;
use continuum_sage::component::{self, Component, Ctx, Running, Teller, Wiring};
use llama::{ProjectedVisual, RowLayout, VisualProjector};
use std::sync::{Arc, OnceLock};
use tokio::sync::mpsc::{UnboundedSender, WeakUnboundedSender};

/// An engine's projector as its callers reach it: published whole, once, when the engine has opened it.
pub(super) struct Opened {
    pub(super) preparer: llama::VisualPreparer,
    worker: Teller<Projection>,
}

pub(super) type Port = Arc<OnceLock<Opened>>;

/// Why an engine has no projector, or a turn with images was not projected.
#[derive(Debug, Clone, thiserror::Error)]
pub enum Unprojected {
    #[error("the visual projector did not load: {0}")]
    Load(String),
    #[error(transparent)]
    Media(#[from] llama::MediaError),
    #[error("the node's regions are out of reach: {0}")]
    Node(Arc<continuum_kernel::resources::topology::NoNode>),
    #[error("a projector already serves this engine")]
    Duplicate,
    #[error("this engine runs no projector")]
    Unavailable,
    #[error("the projector's intake is full")]
    Full,
    #[error("the projection worker failed")]
    Worker,
    #[error("the engine that asked has stopped")]
    EngineStopped,
}

impl From<Unprojected> for InferenceError {
    fn from(why: Unprojected) -> Self {
        match why {
            Unprojected::Media(llama::MediaError::DeliveryRetired) => Self::ViewWithdrawn,
            why => Self::Transient(why.to_string()), // cold: a refused projection ends the turn
        }
    }
}

pub(super) struct Job {
    head: Arc<[i32]>,
    seams: Seams,
    input: Box<VisualInput>,
    turn: TurnRequest,
}

pub(super) fn submit(
    port: &Port,
    queue: &UnboundedSender<Submission>,
    request: GenerationRequest,
) -> Result<(), SchedulerError> {
    let GenerationRequest {
        prompt,
        turn,
    } = request;
    let prompt = match prompt {
        Prompt::Visual { head, seams, input } => {
            let owner = port
                .get()
                .ok_or(SchedulerError::Projector(Unprojected::Unavailable))?;
            return owner
                .worker
                .try_tell(Job {
                    head,
                    seams,
                    input,
                    turn,
                })
                .map_err(|refusal| match refusal {
                    PushError::Full(_) => SchedulerError::Projector(Unprojected::Full),
                    PushError::Stopped(_) => SchedulerError::Closed,
                });
        }
        Prompt::Whole { tokens, seams } => Prompt::Whole { tokens, seams },
        Prompt::After { generation, tail } => Prompt::After { generation, tail },
    };
    queue
        .send(Submission::Turn(GenerationRequest {
            prompt,
            turn,
        }))
        .map_err(|_| SchedulerError::Closed)
}

struct Encoder {
    eye: VisualProjector,
    layout: RowLayout,
    regions: Topology,
}

impl Encoder {
    fn project(&mut self, job: Job) -> Result<GenerationRequest<ProjectedVisual>, InferenceError> {
        let Job {
            head,
            seams,
            input,
            turn,
        } = job;
        let rows = input.project(&mut self.eye, &self.layout, &self.regions)?;
        let prompt = Prompt::Visual {
            head,
            seams,
            input: Box::new(rows),
        };
        Ok(GenerationRequest {
            prompt,
            turn,
        })
    }
}

pub(super) struct Projection {
    encoder: Option<Encoder>,
    lane: WeakUnboundedSender<Submission>,
}

/// What ties a projector to the one engine incarnation it serves: where its turns are told to it, the lane its
/// projected turns go to, and that incarnation's epoch.
pub(super) struct Binding<'e> {
    pub port: &'e Port,
    pub lane: &'e WeakUnboundedSender<Submission>,
    pub epoch: u64,
}

pub(super) fn start(eye: VisualProjector, layout: RowLayout, binding: Binding<'_>) -> Result<Running<Projection>, Unprojected> {
    let Binding { port, lane, epoch } = binding;
    let preparer = eye.preparer();
    let regions = Topology::node(layout.tier()?).map_err(|unreached| Unprojected::Node(Arc::new(unreached)))?;
    let encoder = Some(Encoder {
        eye,
        layout,
        regions,
    });
    let part = component::start(
        Projection { encoder, lane: WeakUnboundedSender::clone(lane) },
        component::node(),
        OwnerId(uuid::Uuid::nil()),
        epoch,
    );
    port.set(Opened { preparer, worker: part.teller() }).map_err(|_| Unprojected::Duplicate)?;
    Ok(part)
}

impl Component for Projection {
    type Input = Job;
    const NAME: &'static str = "persona.visual.projection";
    const QOS: Qos = Qos::Work;
    fn wire(&self, _: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, job: Job, _: &mut Ctx<Self>) {
        let reply = job.turn.response_tx.clone(); // cold: one sender handle a projected turn, never her rows
        if reply.is_closed() {
            return;
        }
        let request = job.turn.request;
        let error = |why: InferenceError| super::driver::tell(&reply, TokenEvent::Error(why));
        let Some(mut encoder) = self.encoder.take() else {
            return error(Unprojected::Worker.into());
        };
        if self.lane.strong_count() == 0 {
            self.encoder = Some(encoder);
            return error(Unprojected::EngineStopped.into());
        }
        // Only this projector is exclusive. The inference lane and async
        // runtime continue serving other inputs throughout native encoding.
        let result = tokio::task::spawn_blocking(move || {
            let start = std::time::Instant::now();
            let result = encoder.project(job);
            let (took, holds) = (start.elapsed(), encoder.eye.compute_bytes());
            (encoder, result, took, holds)
        })
        .await;
        let (encoder, result, took, holds) = match result {
            Ok(done) => done,
            Err(_panicked) => return error(Unprojected::Worker.into()),
        };
        self.encoder = Some(encoder);
        continuum_base::probe!(class = "persona.visual.projected", request = %request, took_us = took.as_micros() as u64, ok = result.is_ok(), compute_bytes = holds as u64, "native visual projection finished");
        let turn = match result {
            Ok(turn) => turn,
            Err(why) => return error(why),
        };
        if reply.is_closed() {
            return;
        }
        if self
            .lane
            .upgrade()
            .is_none_or(|lane| lane.send(Submission::Turn(turn)).is_err())
        {
            error(Unprojected::EngineStopped.into());
        }
    }
}
