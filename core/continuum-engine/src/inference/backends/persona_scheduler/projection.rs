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

pub(super) type Port = Arc<OnceLock<Teller<Projection>>>;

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
                .ok_or_else(|| SchedulerError::Projector("projection unavailable".into()))?;
            return owner
                .try_tell(Job {
                    head,
                    seams,
                    input,
                    turn,
                })
                .map_err(|refusal| match refusal {
                    PushError::Full(_) => {
                        SchedulerError::Projector("projection intake full".into())
                    }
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

pub(super) fn start(
    eye: VisualProjector,
    ctx: &mut llama::Context<'_>,
    port: &Port,
    lane: WeakUnboundedSender<Submission>,
    epoch: u64,
) -> Result<Running<Projection>, String> {
    let layout = eye.row_layout(ctx).map_err(|e| e.to_string())?;
    let regions =
        Topology::node(layout.tier().map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let encoder = Some(Encoder {
        eye,
        layout,
        regions,
    });
    let part = component::start(
        Projection { encoder, lane },
        component::node(),
        OwnerId(uuid::Uuid::nil()),
        epoch,
    );
    port.set(part.teller())
        .map_err(|_| "duplicate projection owner".to_owned())?;
    Ok(part)
}

impl Component for Projection {
    type Input = Job;
    const NAME: &'static str = "persona.visual.projection";
    const QOS: Qos = Qos::Work;
    fn wire(&self, _: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, job: Job, _: &mut Ctx<Self>) {
        let reply = job.turn.response_tx.clone();
        if reply.is_closed() {
            return;
        }
        let request = job.turn.request;
        let error = |why: InferenceError| {
            let _ = reply.send(TokenEvent::Error(why));
        };
        let Some(mut encoder) = self.encoder.take() else {
            return error("projection worker failed".to_owned().into());
        };
        if self.lane.strong_count() == 0 {
            self.encoder = Some(encoder);
            return error("visual engine stopped".to_owned().into());
        }
        // Only this projector is exclusive. The inference lane and async
        // runtime continue serving other inputs throughout native encoding.
        let result = tokio::task::spawn_blocking(move || {
            let start = std::time::Instant::now();
            let result = encoder.project(job);
            (encoder, result, start.elapsed())
        })
        .await;
        let (encoder, result, took) = match result {
            Ok(done) => done,
            Err(why) => return error(format!("projection worker failed: {why}").into()),
        };
        self.encoder = Some(encoder);
        continuum_base::probe!(class = "persona.visual.projected", request = %request, took_us = took.as_micros() as u64, ok = result.is_ok(), "native visual projection finished");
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
            error("visual engine stopped".to_owned().into());
        }
    }
}
