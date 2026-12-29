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

/// The namespace the id of her stream in an open room is made in. Fixed forever: changing it would move every
/// stream a mind holds, and each activity of hers would start once from nothing.
const ROOM_STREAM_NAMESPACE: Uuid = Uuid::from_bytes(*b"stream-of-a-room");

/// The namespace the id of a role's stream over one source mind is made in. Fixed forever: changing it would move
/// every such stream, and a role would read each mind again from nothing.
const READING_STREAM_NAMESPACE: Uuid = Uuid::from_bytes(*b"a-role-reads-her");

/// Two ids as the one name a derived id is made from, in this order.
fn pair(first: Uuid, second: Uuid) -> [u8; 32] {
    let mut both = [0u8; 32];
    let (head, tail) = both.split_at_mut(16);
    head.copy_from_slice(first.as_bytes());
    tail.copy_from_slice(second.as_bytes());
    both
}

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
/// private thinking. Made only by [`Stream::of`] and [`Stream::reading`], so privacy is decided once, from her identity
/// and the room (or from whose material a role reads), and every later reader (what she learns from her own
/// reflections stays sealed with her, PRIVACY-OF-THOUGHT §5) asks the stream, never compares ids again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stream {
    owner: Uuid,
    id: Uuid,
    private: bool,
    /// The mind whose material a role reads on this stream; `None` for a stream of her own activity.
    reads: Option<Uuid>,
}

impl Stream {
    /// The stream of `persona`'s a turn in `room` continues: one for each room she works in, her mind room's among
    /// them (her private thinking). The engine keeps each stream's context whole and switches between them by
    /// pointer, so moving between two activities, or between thinking privately and acting, prefills neither again
    /// (the M5, 2026-12-25 01:24-03:49Z, one stream for all her open rooms: 16 moves between two rooms laid 539,039
    /// tokens down again, half of what the Core prefilled, and each cut her view to 24k-37k tokens from 103k-148k).
    /// A stream is continued only by a turn that names its room: a request made in her name with no room (a utility
    /// prompt, a command sent for her) is not her thinking, has no stream, and so can neither replace the context
    /// she holds nor be learned as hers.
    pub fn of(persona: Uuid, room: Uuid) -> Self {
        let private = is_private_room(persona, room);
        // Her mind room's id is hers alone already. An open room is everyone's, so her stream there is named by both.
        let id = if private { room } else { Uuid::new_v5(&ROOM_STREAM_NAMESPACE, &pair(persona, room)) };
        Self { owner: persona, id, private, reads: None }
    }

    /// The stream a role's mind (the historian) reads one source mind on (ONE-RESIDENT-MODEL-PATIENT-DOCTOR-DREAM §12,
    /// rule 1: one stream per security boundary). It is the role's own: its turns, its age and its lessons are the
    /// role's, never the source's. It is always private, because what it reads is hers (rule 2: private if any source
    /// was private); naming her mind room through [`Stream::of`] would make an open stream of the role's, since only a
    /// mind's OWN mind room is private there. One for each source, the same on every boot, so what the role has read
    /// of her is kept and resumed, and two sources never share a context.
    pub fn reading(role: Uuid, source: Uuid) -> Self {
        Self { owner: role, id: Uuid::new_v5(&READING_STREAM_NAMESPACE, &pair(role, source)), private: true, reads: Some(source) }
    }

    /// Whose stream it is: who she is for learning, fairness and resources, whichever stream of hers runs.
    pub fn owner(&self) -> Uuid {
        self.owner
    }

    /// What the engine keys this stream's context, held view and preserved files by.
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// Her private thinking: what it holds, and what she learns from it, is hers alone.
    pub fn is_private(&self) -> bool {
        self.private
    }

    /// The mind whose material this stream reads, when it is a role's reading of her ([`Stream::reading`]): capture
    /// and learning ask this, so a role's reading is never taken for a view of hers or a lesson of her own.
    pub fn reads(&self) -> Option<Uuid> {
        self.reads
    }
}

/// A role a node's own mind plays for the minds it hosts: work that reads them and is scheduled like any mind's
/// (ONE-RESIDENT-MODEL-PATIENT-DOCTOR-DREAM.md, section 12). The role's mind belongs to the NODE: its id is derived
/// from the node's durable identity, so two nodes' historians are two minds and one node's is the same after every
/// restart (the M5, 2026-12-29: nine boots, one node identity). Never from the role's name alone, which would make
/// every node's historian one mind (Codex, 2026-12-29).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Role {
    /// Reads a mind's episodes and distils what she keeps.
    Historian,
}

impl Role {
    /// This role's mind on the node whose durable identity is `node`.
    pub fn mind_on(self, node: Uuid) -> Uuid {
        let namespace = match self {
            Self::Historian => Uuid::from_bytes(*b"nodes-historian-"),
        };
        Uuid::new_v5(&namespace, node.as_bytes())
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

    // what this catches: two of her activities sharing one stream in the engine (each move between two rooms laid
    // the other's context down again: 539,039 tokens in 16 moves on the M5, 2026-12-25; between her private thinking
    // and her acting, ~130k a move on 2026-12-01), a stream id that moves between boots (her context would start from
    // nothing), two minds in one room sharing a stream, or a private stream that no longer says so.
    #[test]
    fn each_room_of_hers_is_a_stream_of_its_own_and_only_her_mind_room_is_private() {
        let (kimi, saoirse) = (Uuid::new_v4(), Uuid::new_v4());
        let private = Stream::of(kimi, mind_room_id(kimi));
        assert_eq!((private.id(), private.owner(), private.is_private()), (mind_room_id(kimi), kimi, true), "private, and still hers");
        let (here, there) = (Uuid::new_v4(), mind_room_id(saoirse));
        for room in [here, there] {
            let hers = Stream::of(kimi, room);
            assert_eq!((hers.owner(), hers.is_private()), (kimi, false), "a room and another's mind room are open streams of hers");
            assert_eq!(hers.id(), Stream::of(kimi, room).id(), "the same on every boot");
            assert!(![kimi, room, private.id()].contains(&hers.id()), "named by her and the room together, never by either alone");
            assert_ne!(hers.id(), Stream::of(saoirse, room).id(), "two minds in one room each have their own");
        }
        assert_ne!(Stream::of(kimi, here).id(), Stream::of(kimi, there).id(), "each room of hers has its own");
        assert_eq!(Stream::of(kimi, here).reads(), None, "a stream of her own activity reads nobody");
    }

    // what this catches: a role's reading of a mind's private episodes kept on an open stream (Stream::of with her
    // mind room is open for anyone but her, so a dream's read would be captured and learned as open material), two
    // source minds sharing one context of the role's, a reading that is the source's own stream (it would replace
    // her private thinking), or an id that moves between boots (what the role read of her starts from nothing).
    #[test]
    fn a_roles_mind_is_one_per_node_and_the_same_at_every_start() {
        // what this catches: a role id derived from its name alone, so every node's historian is one mind and one
        // node's dream rows could be taken for another's; or an id minted at start, so a restart loses its streams
        let (m5, intel) = (Uuid::from_u128(0x2f0a), Uuid::from_u128(0x9bb2));
        assert_eq!(Role::Historian.mind_on(m5), Role::Historian.mind_on(m5));
        assert_ne!(Role::Historian.mind_on(m5), Role::Historian.mind_on(intel));
        assert_ne!(Role::Historian.mind_on(m5), m5, "the role is a mind of the node, not the node");
    }

    #[test]
    fn a_roles_reading_of_a_mind_is_private_the_roles_own_and_one_for_each_source() {
        let (historian, kimi, saoirse) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let reading = Stream::reading(historian, kimi);
        assert_eq!((reading.owner(), reading.is_private(), reading.reads()), (historian, true, Some(kimi)));
        assert_eq!(reading.id(), Stream::reading(historian, kimi).id(), "the same on every boot");
        assert_ne!(reading.id(), Stream::reading(historian, saoirse).id(), "each source has its own");
        assert_ne!(reading.id(), Stream::reading(kimi, historian).id(), "who reads whom is part of the name");
        let never = [mind_room_id(kimi), mind_room_id(historian), Stream::of(historian, mind_room_id(kimi)).id(), historian, kimi];
        assert!(!never.contains(&reading.id()), "never her private stream, the role's own, or the open stream her mind room would name");
    }
}
