//! Which stream of a mind a request continues, read from the ids its wire form carries.

use continuum_base::external_session::ExternalKey;
use continuum_base::mind_room::Stream;

use crate::inference::backends::persona_scheduler::TurnStream;

/// An id a request carried that is not one. The request is refused: a room that cannot be read would otherwise be
/// taken for no room, and a turn of her private thinking would continue her own stream, in the open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub(super) enum Unread {
    #[error("the request's persona_id is not an id")]
    Persona,
    #[error("the request's room_id is not an id")]
    Room,
    /// It names an external session and a resident at once. They are different kinds of turn, and no request is both:
    /// an external caller never continues, replaces or learns into a mind's stream.
    #[error("the request names an external session and a persona: it is one or the other")]
    ExternalAndResident,
}

/// The stream a request continues: her mind room's for a turn there (her private thinking, PRIVACY-OF-THOUGHT §4-5),
/// else the one of hers for the room it names, each room its own (`Stream::of`); each is kept whole and switched by
/// pointer (the M5, 2026-12-01: her two views on one stream rewrote ~130k tokens at each move; 2026-12-25: two open
/// rooms on one stream, 539,039 tokens over 16 moves). A request that does not name both her and the room is a one-off (`TurnStream::OneOff`): nothing of
/// hers is continued, replaced or learned. So a prompt sent in her name with no room (`inference/llm/request`) runs
/// beside her context, never over it. Decided here for every turn, whoever sent it.
pub(super) fn turn_stream(persona_id: Option<&str>, room_id: Option<&str>, external: Option<ExternalKey>) -> Result<TurnStream, Unread> {
    if let Some(session) = external {
        return if persona_id.is_some() { Err(Unread::ExternalAndResident) } else { Ok(TurnStream::External(session)) };
    }
    let id = |text: Option<&str>, unread: Unread| text.map(uuid::Uuid::parse_str).transpose().map_err(|_| unread);
    let room = id(room_id, Unread::Room)?;
    Ok(match id(persona_id, Unread::Persona)?.zip(room) {
        Some((persona, room)) => TurnStream::Resident(Stream::of(persona, room)),
        None => TurnStream::OneOff,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a room id that does not parse read as no room, so a turn of her private thinking continues
    // her own stream; a persona id that does not parse run as a one-off, her context silently dropped; or
    // a prompt sent in her name with no room replacing the context her stream holds.
    #[test]
    fn an_id_that_is_not_one_refuses_the_request_and_an_absent_one_is_named() {
        let her = uuid::Uuid::from_u128(7);
        let (mut persona, mut mind_room) = ([0u8; uuid::fmt::Hyphenated::LENGTH], [0u8; uuid::fmt::Hyphenated::LENGTH]);
        let persona: &str = her.hyphenated().encode_lower(&mut persona);
        let mind_room: &str = continuum_base::mind_room::mind_room_id(her).hyphenated().encode_lower(&mut mind_room);
        assert_eq!(turn_stream(Some(persona), Some("not-a-room"), None), Err(Unread::Room));
        assert_eq!(turn_stream(Some("not-her"), None, None), Err(Unread::Persona));
        assert_eq!(turn_stream(None, Some("not-a-room"), None), Err(Unread::Room), "refused whoever asked");
        assert_eq!(turn_stream(None, None, None), Ok(TurnStream::OneOff), "no persona: a one-off");
        assert_eq!(turn_stream(Some(persona), None, None), Ok(TurnStream::OneOff), "her name with no room: a one-off beside her context, never over it");
        let room = uuid::Uuid::from_u128(9);
        let mut text = [0u8; uuid::fmt::Hyphenated::LENGTH];
        assert_eq!(turn_stream(Some(persona), Some(room.hyphenated().encode_lower(&mut text)), None), Ok(TurnStream::Resident(Stream::of(her, room))), "a room: her stream for that room");
        assert!(turn_stream(Some(persona), Some(mind_room), None).is_ok_and(|stream| stream.resident().is_some_and(|stream| stream.is_private())), "her mind room: private");
    }

    // what this catches: an external session run as a resident's turn (its caller continuing, replacing or learning
    // into her stream) because the request also carried her name; or a session dropped to an anonymous one-off.
    #[test]
    fn an_external_session_is_its_own_kind_of_turn_and_never_a_residents() {
        use continuum_base::external_session::{ExternalKey, Principal, SessionId};
        let session = ExternalKey::of(&Principal::from_digest([3; 32]), &SessionId::from_digest([4; 32]));
        assert_eq!(turn_stream(None, None, Some(session)), Ok(TurnStream::External(session)));
        assert!(turn_stream(None, None, Some(session)).is_ok_and(|stream| stream.resident().is_none()), "no resident is behind it");
        let mut text = [0u8; uuid::fmt::Hyphenated::LENGTH];
        let her: &str = uuid::Uuid::from_u128(7).hyphenated().encode_lower(&mut text);
        assert_eq!(turn_stream(Some(her), None, Some(session)), Err(Unread::ExternalAndResident), "both named: refused, never guessed");
    }
}
