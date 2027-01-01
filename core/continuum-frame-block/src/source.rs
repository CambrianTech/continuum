//! What a producer of camera frames hands the consumer that reads one. The producer keeps descriptors while a turn
//! is fitted and refitted; a frame is acquired once, when the consumer is about to read it. The producer says nothing
//! of a projector, a device or a model: it hands over a held range and the permit to read it for this audience.

use crate::delivery::Delivery;
use continuum_frame::FrameView;
use continuum_pass::{fit::Framed, Hold};
use std::sync::Arc;
use uuid::Uuid;

/// One frame handed over: which view, where its planes lie in the held range, what keeps that range, and the permit
/// to read it.
pub struct Acquired {
    pub view: FrameView,
    pub framed: Framed,
    /// Keeps the range mapped and unwritten until the consumer's work on it has landed. Boxed once, here.
    pub hold: Box<dyn Hold>,
    pub permit: Delivery,
}

/// Why a frame was not handed over.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Unacquired {
    #[error("the camera was withdrawn before its frame was read")]
    Withdrawn,
    #[error("the viewer is not in this camera's audience now")]
    Audience,
    #[error("the frame is no longer the newest its source holds: it was superseded, or its track closed")]
    Retired,
    #[error("the held frame cannot be read at this view")]
    Unfit,
}

/// A view a consumer may acquire later. Resolving the descriptor and taking the lease happen together, so a live
/// track cannot advance between them; the audience and current access are checked again at acquisition, and a retired
/// generation or a recycled slot refuses.
pub trait FrameSource: Send + Sync {
    /// Is the original opening still valid for a retry? No frame access.
    /// A live opening does not guarantee a frame. Acquire still checks the grant.
    fn opening_live(&self) -> bool;

    fn acquire(&self, viewer: Uuid, room: Uuid) -> Result<Acquired, Unacquired>;
}

/// The views one viewer was granted in one room, reusable across the fits of a turn. Which message they sit at and
/// which request carries them are facts of one fitted turn and never travel with this selection.
#[derive(Clone)]
pub struct CameraViews {
    viewer: Uuid,
    room: Uuid,
    views: Arc<[Box<dyn FrameSource>]>,
}

impl CameraViews {
    pub fn new(viewer: Uuid, room: Uuid, views: Arc<[Box<dyn FrameSource>]>) -> Self {
        Self { viewer, room, views }
    }

    pub fn belongs_to(&self, viewer: Uuid, room: Uuid) -> bool {
        self.viewer == viewer && self.room == room
    }

    pub fn viewer(&self) -> Uuid {
        self.viewer
    }

    pub fn room(&self) -> Uuid {
        self.room
    }

    pub fn views(&self) -> &Arc<[Box<dyn FrameSource>]> {
        &self.views
    }
}
