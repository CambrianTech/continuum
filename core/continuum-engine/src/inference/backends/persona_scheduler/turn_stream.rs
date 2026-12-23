//! What a turn continues: the one fact every scheduler site asks, said once as a type (DRIVER-GATEWAY.md, "G2: an
//! external session"). A site matches it; none infers it from an id that happens to be absent.

use continuum_base::mind_room::Stream;

/// What a turn continues in the engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnStream {
    /// A stream of a resident mind's (her own, or her mind room's): kept whole across turns and restarts, hers to
    /// learn from, switched by pointer.
    Resident(Stream),
    /// Nothing: a probe, a utility prompt, a prompt sent in her name with no room. It runs under an id of its own
    /// and its blocks are released when the turn ends.
    OneOff,
}

impl TurnStream {
    /// Her stream, when this turn continues a resident's: the only turns that learn, are hosted, and keep a view.
    pub fn resident(self) -> Option<Stream> {
        match self {
            Self::Resident(stream) => Some(stream),
            Self::OneOff => None,
        }
    }
}
