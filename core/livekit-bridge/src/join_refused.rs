//! Why a listener's join did not happen, as the core acts on it. The SDK's connect errors are read here and
//! nowhere else.
use std::{error::Error, time::Duration};

use continuum_bridge_protocol::JoinRefused;
use livekit::RoomError;
use livekit_api::signal_client::SignalError;

/// A join that did not happen: what the core acts on, and the same in words for its log.
pub(crate) struct Refusal {
    pub(crate) refused: JoinRefused,
    pub(crate) why: String,
}

impl Refusal {
    /// A join whose connect failed. `patience` is how long that connect waits on a silent server.
    pub(crate) fn of(error: &RoomError, patience: Duration) -> Self {
        Self { refused: join_refused(error, patience), why: format!("the listener did not join: {error}") }
    }
}

/// Which refusal a failed connect is. Whether a server answered is the signal client's to say; its error sits
/// under the engine's, a type the SDK does not export, so it is found among the error's sources. Every signal
/// error is named: one a newer SDK adds fails the build here until it is placed. A failure with no signal error
/// under it (the peer connection, the engine) came after the server let the join in, and is asked again.
fn join_refused(error: &RoomError, patience: Duration) -> JoinRefused {
    let mut cause: Option<&(dyn Error + 'static)> = Some(error);
    while let Some(error) = cause {
        if let Some(signal) = error.downcast_ref::<SignalError>() {
            return match signal {
                // After a failed handshake the SDK asks the server's validate endpoint why, and reports a 4xx
                // from it as `Client` (livekit-api signal_client, `validate`): the token, the keys, the grant.
                SignalError::Client(..)
                | SignalError::TokenFormat
                | SignalError::UrlParse(_)
                | SignalError::LeaveRequest { .. } => JoinRefused::Rejected,
                SignalError::WsError(_)
                | SignalError::Server(..)
                | SignalError::ProtoParse(_)
                | SignalError::Timeout(_)
                | SignalError::SendError
                | SignalError::RegionError(_) => JoinRefused::Unavailable { after: patience },
            };
        }
        cause = error.source();
    }
    JoinRefused::Unavailable { after: patience }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a refused token read as a server that is away, so the core asks again for as long as
    // the call lives and gets the same no each time; an absent server read as a refusal, so the listener is not
    // asked for again and the call stays deaf and blind after its server is back; and a signal error the walk
    // no longer finds (the SDK's own copy of the type drifting from the one named here), which would read every
    // refusal as an absent server.
    #[test]
    fn a_server_that_refused_is_rejected_and_one_that_never_answered_is_asked_again() {
        let patience = Duration::from_secs(5);
        let away = JoinRefused::Unavailable { after: patience };
        // `.into()` is the SDK's own conversion into its engine error: this compiles only while the signal
        // error named here is the type the SDK wraps.
        let read = |signal: SignalError| join_refused(&RoomError::Engine(signal.into()), patience);

        // the status is not read; a 4xx is what makes the SDK report `Client` at all
        assert_eq!(read(SignalError::Client(Default::default(), "invalid token".into())), JoinRefused::Rejected);
        assert_eq!(read(SignalError::TokenFormat), JoinRefused::Rejected);
        assert_eq!(read(SignalError::Timeout("signal connection timed out".into())), away);
        assert_eq!(read(SignalError::Server(Default::default(), String::new())), away);
        assert_eq!(join_refused(&RoomError::Internal("the peer connection did not come up".into()), patience), away);
    }
}
