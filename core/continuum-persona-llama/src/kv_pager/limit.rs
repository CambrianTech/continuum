//! A test's cap on the room relief plans the parked minds into (`KvAct::LimitParkedRoom`, test-fixtures only): the only
//! way a small model on a large machine sees relief let pages go. It can only lower the room the pager measured, never
//! raise it, and every page read, ranking, arrival protection and release is the pager's own. Without the feature the
//! limit is nothing: the room passes through and nobody is told.

use continuum_persona_engine::persona::PersonaId;

/// What one relief pass under a cap gave back, read back from the fork per mind: never what was planned.
#[cfg(feature = "test-fixtures")]
#[derive(Debug)]
pub struct Relieved {
    pub let_go: Vec<(PersonaId, u64)>,
}

#[cfg(feature = "test-fixtures")]
#[derive(Default)]
pub(super) struct Limit {
    set: Option<(u64, tokio::sync::mpsc::UnboundedSender<Relieved>)>,
    pass: Vec<(PersonaId, u64)>,
}

#[cfg(feature = "test-fixtures")]
impl Limit {
    pub(super) fn set(&mut self, set: Option<(u64, tokio::sync::mpsc::UnboundedSender<Relieved>)>) {
        self.set = set;
    }
    pub(super) fn cap(&self, room: u64) -> u64 {
        self.set.as_ref().map_or(room, |(cap, _)| room.min(*cap))
    }
    pub(super) fn gave(&mut self, mind: PersonaId, bytes: u64) {
        if self.set.is_some() {
            self.pass.push((mind, bytes));
        }
    }
    /// The pass ended: its capped releases are said once, and a test that stopped listening is no fault of the pager's.
    pub(super) fn passed(&mut self) {
        let let_go = std::mem::take(&mut self.pass);
        if let Some((_, said)) = &self.set {
            if said.send(Relieved { let_go }).is_err() {
                self.set = None;
            }
        }
    }
}

#[cfg(not(feature = "test-fixtures"))]
#[derive(Default)]
pub(super) struct Limit;

#[cfg(not(feature = "test-fixtures"))]
impl Limit {
    pub(super) fn cap(&self, room: u64) -> u64 {
        room
    }
    pub(super) fn gave(&mut self, _mind: PersonaId, _bytes: u64) {}
    pub(super) fn passed(&mut self) {}
}
