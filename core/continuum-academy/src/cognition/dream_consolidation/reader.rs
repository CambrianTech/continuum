//! Whose turn a dream's reading of a mind is.
//!
//! Where this node's own engine serves the model, a dream is the historian's turn (ONE-RESIDENT-MODEL-PATIENT-DOCTOR-DREAM
//! section 12): the role's private stream for that mind, kept, paged and resumed as any stream is, so what a stopped
//! dream had read is the start of the next. As a one-off it was read from zero after every stop (2026-12-29: IntelMac
//! 62 of 62 passes unfinished in 43.6 pass-hours, the M5 102 of 102). It is never her own turn: run as her, a dream
//! replaced her conversation's context (the M5, 2026-11-21: prefix reuse p50 0.94 to 0.0). Another engine keeps no
//! stream of ours, so a dream there is a one-off and says neither the role nor whom it reads.

use std::sync::Arc;

use continuum_base::mind_room::Role;
use uuid::Uuid;

use crate::identity::PeerId;
use crate::inference::role_seat::{Held, RoleSeat, Seats};

/// Who a dream's generations are sent as.
#[derive(Clone)]
pub(super) enum Reader {
    /// Nobody: the engine that serves it keeps nothing of it.
    OneOff,
    /// The historian of this node, on its seat.
    Historian(Arc<RoleSeat>),
}

impl Reader {
    /// For `model` on `node`: the node's historian where its own engine serves it.
    pub(super) fn served(model: &str, node: PeerId) -> Self {
        match crate::inference::read_cost::serves(model) {
            true => Self::Historian(Seats::node().of(Role::Historian.mind_on(node.0))),
            false => Self::OneOff,
        }
    }

    /// The role has work while this is held. A one-off seats nobody.
    pub(super) fn hold(&self) -> Option<Held> {
        match self {
            Self::OneOff => None,
            Self::Historian(seat) => Some(seat.hold()),
        }
    }

    /// `request` as this reader's own turn over `source`'s material.
    pub(super) fn reading(&self, source: Option<Uuid>, request: crate::ai::types::TextGenerationRequest) -> crate::ai::types::TextGenerationRequest {
        match (self, source) {
            (Self::Historian(seat), Some(source)) => crate::ai::types::TextGenerationRequest { persona_id: Some(seat.mind().to_string()), reads: Some(source), ..request }, // boundary: the request names its persona in text
            (Self::Historian(_), None) | (Self::OneOff, _) => request,
        }
    }
}
