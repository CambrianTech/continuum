//! Why a room connection ended, as the core acts on it. The SDK's reasons are read here and nowhere else.
use continuum_bridge_protocol::RoomEnd;
use livekit::DisconnectReason;

/// Which end `reason` is. Every reason is named: one a newer SDK adds fails the build here until it is placed.
pub(crate) fn room_end(reason: DisconnectReason) -> RoomEnd {
    match reason {
        // `UnknownReason` is what the SDK reports once its own reconnection has given up (livekit rtc_engine,
        // reconnection_needed); the rest are the server or the transport going away under a room that still
        // exists or will again.
        DisconnectReason::UnknownReason
        | DisconnectReason::ServerShutdown
        | DisconnectReason::StateMismatch
        | DisconnectReason::JoinFailure
        | DisconnectReason::Migration
        | DisconnectReason::SignalClose
        | DisconnectReason::ConnectionTimeout
        | DisconnectReason::MediaFailure => RoomEnd::Lost,
        DisconnectReason::ClientInitiated => RoomEnd::Closed,
        DisconnectReason::DuplicateIdentity => RoomEnd::Replaced,
        DisconnectReason::ParticipantRemoved
        | DisconnectReason::RoomDeleted
        | DisconnectReason::RoomClosed
        | DisconnectReason::UserUnavailable
        | DisconnectReason::UserRejected
        | DisconnectReason::SipTrunkFailure
        | DisconnectReason::AgentError => RoomEnd::Ended,
    }
}

/// How a room's loop ended, as said to the core: with the SDK's reason, or with none. The SDK ends a room's
/// events with no `Disconnected` when this side closes it: `close` hands the room's task its last event and
/// its stop together, then drops every listener (livekit 0.7.36 room/mod.rs:1043-1064, room_task's select).
pub(crate) fn ended(reason: Option<DisconnectReason>) -> (RoomEnd, String) {
    match reason {
        Some(reason) => (room_end(reason), format!("{reason:?}")),
        None => (RoomEnd::Closed, "its events ended".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the SDK's give-up (reported as "unknown") read as an end nobody restores, so a network
    // loss longer than its ten attempts leaves the call deaf and blind for good; and a duplicate identity read
    // as lost, so two holders of one listener identity take the room from each other without end.
    #[test]
    fn a_connection_the_sdk_gave_up_on_is_lost_and_a_replaced_one_is_not() {
        assert_eq!(room_end(DisconnectReason::UnknownReason), RoomEnd::Lost);
        assert_eq!(room_end(DisconnectReason::ServerShutdown), RoomEnd::Lost);
        assert_eq!(room_end(DisconnectReason::DuplicateIdentity), RoomEnd::Replaced);
        assert_eq!(room_end(DisconnectReason::ClientInitiated), RoomEnd::Closed);
        assert_eq!(room_end(DisconnectReason::RoomDeleted), RoomEnd::Ended);
    }

    // what this catches: a room this side closed whose events ended without the SDK's `Disconnected` read as
    // anything but closed (lost: the core joins again a room it asked to leave).
    #[test]
    fn a_room_whose_events_ended_with_no_reason_was_closed_here() {
        assert_eq!(ended(None).0, RoomEnd::Closed);
        assert_eq!(ended(Some(DisconnectReason::UnknownReason)), (RoomEnd::Lost, "UnknownReason".to_string()));
    }
}
