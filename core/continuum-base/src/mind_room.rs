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

/// One of her streams in the engine: whose it is, the id the engine keys its context by, and whether it is her
/// private thinking. She has one for each room she acts in and one for her mind room: the engine keeps each whole, so
/// moving between her activities is a pointer, never a prefill (Atlas, the M5, 2026-12-19 14:38Z: one stream for every
/// open room, and his act moving to another room's view re-prefilled 762,861 of 773,159 tokens).
/// The id keys her context (KV, token history, checkpoints, held view, preserved files); `owner` is who she is for
/// learning, fairness, grants and service, whichever stream of hers runs: never key those by the id. Made only by [`Stream::of`], so privacy is decided once, from her identity and the room, and
/// every later reader (what she learns from her own reflections stays sealed with her, PRIVACY-OF-THOUGHT §5) asks
/// the stream, never compares ids again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stream {
    owner: Uuid,
    id: Uuid,
    private: bool,
    room: Uuid,
}

impl Stream {
    /// The stream of `persona`'s a turn in `room` continues: her mind room's for a turn there, her own otherwise.
    /// The engine keeps each stream's context whole and switches between them by pointer, so moving between
    /// thinking privately and acting in a room never prefills either again. A stream is continued only by a turn
    /// that names its room: a request made in her name with no room (a utility prompt, a command sent for her) is
    /// not her thinking, has no stream, and so can neither replace the context she holds nor be learned as hers.
    pub fn of(persona: Uuid, room: Uuid) -> Self {
        if is_private_room(persona, room) {
            Self { owner: persona, id: room, private: true, room }
        } else {
            let mut hers = [0u8; 32];
            hers[..16].copy_from_slice(persona.as_bytes());
            hers[16..].copy_from_slice(room.as_bytes());
            Self { owner: persona, id: Uuid::new_v5(&MIND_ROOM_NAMESPACE, &hers), private: false, room }
        }
    }

    /// Whose stream it is: who she is for learning, fairness and resources, whichever stream of hers runs.
    pub fn owner(&self) -> Uuid {
        self.owner
    }

    /// What the engine keys this stream's context, held view and preserved files by.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The room this turn runs in: what the stream's context serves once the turn changes it. Her mind room for her
    /// private stream.
    pub fn room(&self) -> Uuid {
        self.room
    }

    /// Her private thinking: what it holds, and what she learns from it, is hers alone.
    pub fn is_private(&self) -> bool {
        self.private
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
    // move between them rewrote ~130k tokens on the M5, 2026-12-01), someone else's room taken for a
    // private one, or a private stream that no longer says so.
    #[test]
    fn a_turn_in_her_mind_room_continues_her_private_stream_and_any_other_her_own() {
        let kimi = Uuid::new_v4();
        let private = Stream::of(kimi, mind_room_id(kimi));
        assert_eq!((private.id(), private.owner(), private.is_private(), private.room()), (mind_room_id(kimi), kimi, true, mind_room_id(kimi)), "private, and still hers");
        // what this also catches: every open room of hers sharing one stream (each move between two rooms re-prefilled
        // the other's whole view: 762,861 tokens, the M5, 2026-12-19), two citizens in one room sharing one, or an id
        // that moves between boots.
        let rooms = [Uuid::new_v4(), mind_room_id(Uuid::new_v4())];
        for room in rooms {
            let hers = Stream::of(kimi, room);
            assert_eq!((hers.owner(), hers.is_private(), hers.room()), (kimi, false, room), "a room and another's mind room are open streams of hers, which say the room");
            assert_eq!(hers.id(), Stream::of(kimi, room).id(), "the same on every boot");
            assert!(hers.id() != kimi && hers.id() != room && hers.id() != private.id(), "its own id: neither hers, the room's, nor her private stream's");
            assert_ne!(hers.id(), Stream::of(Uuid::new_v4(), room).id(), "another citizen in the same room has her own");
        }
        assert_ne!(Stream::of(kimi, rooms[0]).id(), Stream::of(kimi, rooms[1]).id(), "each room of hers has its own stream");
    }
}
