//! The engine's sight: its projector, opened as the engine starts or handed to it while it serves. One way in for both,
//! so a projector fetched while minds are thinking needs no other engine and moves none of them.

use super::*;
use super::super::geometry::Eye;
use super::super::projection::{self, Projection, Unprojected};
use llama::{MediaError, RowLayout, VisualProjector};

pub(super) struct Sight<'s> {
    pub(super) port: projection::Port,
    /// This engine's own queue, held weakly: where a projected turn goes on.
    pub(super) lane: tokio::sync::mpsc::WeakUnboundedSender<Submission>,
    pub(super) stages_on: tokio::runtime::Handle,
    pub(super) state: &'s continuum_sage::component::State<EngineState>,
    pub(super) incarnation: Incarnation,
    /// The worker its pictures go through, for as long as this engine serves.
    pub(super) worker: Option<continuum_sage::component::Running<Projection>>,
}

impl Sight<'_> {
    pub(super) fn eye(&self) -> Eye {
        match self.worker {
            Some(_) => Eye::Frames,
            None => Eye::Absent,
        }
    }

    /// Open `eye`, whose rows go where `layout` says. Every projector has a way in for a camera frame (in place on its
    /// device, or fitted on the host and uploaded), so one that cannot build its route is a fault, by name.
    pub(super) fn open(&mut self, eye: VisualProjector, layout: Result<RowLayout, MediaError>) -> Result<(), StartError> {
        eye.preparer().fits_frames(crate::inference::llamacpp_adapter::frames::tiers).map_err(StartError::Frames)?;
        let layout = layout.map_err(|why| StartError::Projection(why.into()))?;
        if self.worker.is_some() {
            return Err(StartError::Projection(Unprojected::Duplicate));
        }
        let _runtime = self.stages_on.enter();
        let binding = projection::Binding { port: &self.port, lane: &self.lane, epoch: self.incarnation.get() };
        self.worker = Some(projection::start(eye, layout, binding).map_err(StartError::Projection)?);
        Ok(())
    }

    /// Open a projector on an engine that already serves, and publish that it sees. One that does not open leaves the
    /// engine as it was, serving, and says why.
    pub(super) fn seat(&mut self, eye: VisualProjector, layout: Result<RowLayout, MediaError>) {
        let opened = self.open(eye, layout);
        if opened.is_ok() {
            self.state.change(|state| match state {
                EngineState::Ready(geometry) => {
                    geometry.sees();
                    true
                }
                _ => false,
            });
        }
        continuum_base::probe!(class = "persona.visual.seated", incarnation = ?self.incarnation, ok = opened.is_ok(), why = ?opened.err().map(|why| why.to_string()),
            "a projector came to an engine that serves");
    }
}
