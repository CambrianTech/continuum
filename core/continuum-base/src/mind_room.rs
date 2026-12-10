//! Her mind room's identity: the one fact every layer asks of a turn, whether it is her private
//! thinking (PRIVACY-OF-THOUGHT.md §4). Pure, from her identity alone, and kept here at the floor so
//! the engine can key her private stream without importing the rooms above it: a turn in her mind
//! room continues a stream of its own, kept whole beside hers and switched by pointer (§5), whoever
//! sent it.

use uuid::Uuid;

/// The namespace her mind room id (and every id derived from her private space) is made in. Fixed
/// forever: changing it would move every citizen's mind room.
pub const MIND_ROOM_NAMESPACE: Uuid = Uuid::from_bytes([
    0x6d, 0x69, 0x6e, 0x64, 0x2d, 0x72, 0x6f, 0x6f, 0x6d, 0x2d, 0x6f, 0x66, 0x2d, 0x68, 0x65, 0x72,
]);

/// Her mind room's id: the same on every boot and every node she lives on, and different for every
/// citizen.
pub fn mind_room_id(persona: Uuid) -> Uuid {
    Uuid::new_v5(&MIND_ROOM_NAMESPACE, persona.as_bytes())
}

/// Whether `room` is `persona`'s mind room: THE gate every capture sink asks, and how the engine
/// knows a turn continues her private stream.
pub fn is_private_room(persona: Uuid, room: Uuid) -> bool {
    room == mind_room_id(persona)
}

/// The stream of hers a turn in `room` continues: her mind room's for a turn there, her own otherwise.
/// The engine keeps each stream's context whole and switches between them by pointer, so moving
/// between thinking privately and acting in a room never prefills either again; learning stays with
/// her own stream, so private thinking is never trained on (PRIVACY-OF-THOUGHT §5).
pub fn stream_of(persona: Uuid, room: Option<Uuid>) -> Uuid {
    match room {
        Some(room) if is_private_room(persona, room) => room,
        _ => persona,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a mind room id that moves between boots (her private space would lose its
    // room), or that two citizens share (one could read the other's private turns as her own).
    #[test]
    fn her_mind_room_is_stable_hers_alone_and_no_other_room_is_private() {
        let kimi = Uuid::new_v4();
        let saoirse = Uuid::new_v4();
        assert_eq!(mind_room_id(kimi), mind_room_id(kimi), "stable");
        assert_ne!(mind_room_id(kimi), mind_room_id(saoirse), "hers alone");
        assert!(is_private_room(kimi, mind_room_id(kimi)));
        assert!(!is_private_room(saoirse, mind_room_id(kimi)), "her room is not private for anyone else");
        assert!(!is_private_room(kimi, Uuid::new_v4()), "an ordinary room is open");
    }

    // what this catches: her private thinking and her acting sharing one stream in the engine (each
    // move between them rewrote ~130k tokens on the M5, 2026-12-01), or someone else's room taken
    // for a private one.
    #[test]
    fn a_turn_in_her_mind_room_continues_her_private_stream_and_any_other_her_own() {
        let kimi = Uuid::new_v4();
        assert_eq!(stream_of(kimi, Some(mind_room_id(kimi))), mind_room_id(kimi), "private");
        assert_eq!(stream_of(kimi, Some(Uuid::new_v4())), kimi, "a room is hers");
        assert_eq!(stream_of(kimi, None), kimi, "no room is hers");
        assert_eq!(stream_of(kimi, Some(mind_room_id(Uuid::new_v4()))), kimi, "another's mind room is not private for her");
    }
}
