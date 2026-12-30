//! Her camera views on a turn that runs on a peer: acquired once, as the request leaves, and written beside it; read
//! there into views of the same viewer and room, which then go through that node's own door. Neither the lane nor the
//! seat knows what a view is: they carry bytes.

use super::{CameraScope, FrameInputs, Inputs};
use crate::ai::inference_error::InferenceError;
use crate::ai::types::TextGenerationRequest;
use continuum_frame_block::{carried::{arrived, Arrived, Uncarried}, delivery::{Consumption, Delivery}};

/// Her views as bytes, and the permits they were read under.
pub struct Sent {
    pub beside: Vec<u8>,
    permits: Vec<Delivery>,
}

impl Sent {
    /// The seat's turn read `read` of them. A view is a notice each, so none counts as seen unless all were.
    pub fn seen(&self, read: Option<u32>) {
        if read.is_some_and(|read| read as usize == self.permits.len()) {
            self.permits.iter().for_each(Delivery::consumed);
        }
    }
}

/// A peer's views on this node: bound to the turn it asked for, and the notice of each.
pub struct Arriving {
    pub frames: FrameInputs,
    read: Vec<Consumption>,
}

impl Arriving {
    /// How many of them her turn has read. Her permits last as long as this does, so it is asked after the turn.
    pub fn read(&self) -> u32 {
        self.read.iter().filter(|view| view.observed()).count() as u32 // at most the 255 a request carries
    }
}

fn protocol(why: impl std::fmt::Display) -> InferenceError {
    InferenceError::Protocol(why.to_string()) // cold: a refused view ends the turn
}

impl FrameInputs {
    /// Acquire her views now and write them: the message they sit at, whether that message is only their place, how
    /// many there are, then each view.
    pub fn carry(&self) -> Result<Sent, InferenceError> {
        let Inputs::Camera { scope, views } = &self.inputs else {
            return Err(protocol("an attached image crosses inside its message"));
        };
        let message = u32::try_from(self.message).map_err(protocol)?;
        let count = u8::try_from(views.len()).map_err(protocol)?;
        let mut beside = Vec::new();
        beside.extend_from_slice(&message.to_le_bytes());
        beside.extend_from_slice(&[u8::from(self.blank), count]);
        let mut permits = Vec::with_capacity(views.len());
        for source in views.iter() {
            let acquired = source.acquire(scope.viewer, scope.room).map_err(super::unacquired)?;
            acquired.carry_into(&mut beside).map_err(|refused| match refused {
                Uncarried::Withdrawn => InferenceError::ViewWithdrawn,
                refused => protocol(refused),
            })?;
            permits.push(acquired.permit);
        }
        Ok(Sent { beside, permits })
    }

    /// The views a peer sent beside `request`, held in this node's memory ([`Self::arriving_in`]).
    pub fn arriving(request: &TextGenerationRequest, beside: &[u8]) -> Result<Arriving, InferenceError> {
        let regions = super::tiers(continuum_blocks::TierKind::Ram).map_err(protocol)?;
        Self::arriving_in(request, beside, regions.as_ref())
    }

    /// The views a peer sent beside `request`, held on `regions`. Her viewer and room are the request's own, so a peer can
    /// show a turn only what it sent with that turn; the views' permits end with what this returns.
    pub(crate) fn arriving_in(request: &TextGenerationRequest, beside: &[u8], regions: &dyn continuum_blocks::Regions) -> Result<Arriving, InferenceError> {
        let id = |text: Option<&str>| text.and_then(|text| uuid::Uuid::parse_str(text).ok()).ok_or_else(|| protocol("a camera view needs its viewer and room"));
        let (viewer, room) = (id(request.persona_id.as_deref())?, id(request.room_id.as_deref())?);
        let (&[a, b, c, d, blank, count], mut rest) = beside.split_first_chunk::<6>().ok_or_else(|| protocol("the views end early"))?;
        let message = usize::try_from(u32::from_le_bytes([a, b, c, d])).map_err(protocol)?;
        let frames = (0..count).map(|_| Arrived::read(&mut rest, regions)).collect::<Result<Vec<_>, _>>().map_err(protocol)?;
        if !rest.is_empty() || !Self::can_place(request, message) {
            return Err(protocol("the views do not match the request they came with"));
        }
        let (views, read) = arrived(viewer, room, frames);
        if views.views().is_empty() {
            return Err(protocol("empty visual observation"));
        }
        let inputs = Inputs::Camera { scope: CameraScope { viewer, room }, views: views.views().clone() }; // cold: one handle for the turn
        Ok(Arriving { frames: Self { request: request.request_id, message, blank: blank != 0, inputs }, read })
    }
}
