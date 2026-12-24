//! A test's cap on the room relief plans the parked minds into (`KvAct::LimitParkedRoom`, test-fixtures only): the only
//! way a small model on a large machine sees relief let pages go. It can only lower the room the pager measured, never
//! raise it, and every page read, ranking, arrival protection and release is the pager's own. Without the feature the
//! limit is nothing: the room passes through and nobody is told.

use continuum_persona_engine::persona::PersonaId;

/// What one relief pass under a cap did. Every capped pass says one, so a test never waits on a pass that had nothing to
/// measure.
#[cfg(feature = "test-fixtures")]
#[derive(Debug, PartialEq, Eq)]
pub enum Relieved {
    /// No device here holds pages resident by a view: relief plans nothing, and nothing was measured.
    Unsupported,
    /// What the pass gave back, read back from the fork per mind: never what was planned. Empty: measured, and nothing
    /// was let go.
    Measured { let_go: Vec<(PersonaId, u64)> },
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
    /// The pass ended: its capped releases are said once.
    pub(super) fn passed(&mut self) {
        let let_go = std::mem::take(&mut self.pass);
        self.say(Relieved::Measured { let_go });
    }
    /// The pass ended before any page was read: no device views pages here.
    pub(super) fn unsupported(&mut self) {
        self.pass.clear();
        self.say(Relieved::Unsupported);
    }
    /// A test that stopped listening is no fault of the pager's: its cap goes with it.
    fn say(&mut self, pass: Relieved) {
        if self.set.as_ref().is_some_and(|(_, said)| said.send(pass).is_err()) {
            self.set = None;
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
    pub(super) fn unsupported(&mut self) {}
}
