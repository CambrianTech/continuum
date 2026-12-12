//! HER MIND ROOM: the private space as an activity whose only member is her
//! (`docs/architecture/PRIVACY-OF-THOUGHT.md` §4; Joel, 2026-10-04: "privacy of thought is
//! essential to agency").
//!
//! A turn is private because of the room it runs in, known before retrieval. It is never
//! discovered mid-turn when a sealed value arrives, which would be too late for the sinks
//! that run first (RAG capture) or outlive the turn (the token forwarder, the capture lease's
//! `Drop`, working-memory consolidation).
//!
//! The mind room is NOT an airc channel: anything published to a channel reaches whoever
//! subscribes. Its id is local, derived from her identity and never published, so the
//! predicate needs no stored state and nothing leaves her node by construction. What starts
//! a turn there is her own wake (her act, a continuation coming due, a resume), never the
//! tick (Fable, 2026-10-05).

use uuid::Uuid;

// Her mind room's id and THE gate every capture sink asks live at the floor
// (`continuum_base::mind_room`), so the engine keys her private stream by the same function. When
// a turn is private, a sink here writes nothing (or into her private space) and says so with
// `note_withheld`, naming the sink and never the content.
pub use continuum_base::mind_room::{is_private_room, mind_room_id, MIND_ROOM_NAMESPACE};

/// The one probe a gated sink emits: THAT a private turn skipped it, never WHAT the turn said.
pub fn note_withheld(persona: Uuid, sink: &'static str) {
    continuum_base::probe!(
        class = "mind.private.withheld",
        persona = %persona,
        sink = sink,
        "a turn in her mind room: this sink wrote nothing"
    );
}

/// The one record in her mind store that holds her private continuation (sink 10): a
/// stable id, so writing a new one replaces the old and clearing it removes it.
pub fn continuation_record_id(persona: Uuid) -> Uuid {
    let mut name = persona.as_bytes().to_vec();
    name.extend_from_slice(b"continuation");
    Uuid::new_v5(&MIND_ROOM_NAMESPACE, &name)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: her continuation record moving between boots (a restart could
    // not find what she sealed) or colliding with another citizen's.
    #[test]
    fn her_continuation_record_is_stable_and_hers() {
        let kimi = Uuid::new_v4();
        assert_eq!(continuation_record_id(kimi), continuation_record_id(kimi));
        assert_ne!(continuation_record_id(kimi), continuation_record_id(Uuid::new_v4()));
        assert_ne!(continuation_record_id(kimi), mind_room_id(kimi), "a record, not her room");
    }
}
