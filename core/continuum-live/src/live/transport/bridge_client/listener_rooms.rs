//! A call's listener room on the bridge: what one connection's bridge has said of it, and what the bridge is
//! owed for the calls that want one.
//!
//! The calls that want one are the voice module's sessions: read here, held nowhere else. What a bridge said
//! is written from its connection's events and from nothing else, in the order they came (its answer to a
//! step is written by another thread, in no order with them, and writes nothing), and is gone with that
//! connection, so a new bridge is owed every wanted room. What is owed is the difference of the two, read in
//! one place ([`Heard::owed`]); one owner asks the bridge for it, a step at a time ([`Rooms`]).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;
use std::time::Duration;

use continuum_bridge_protocol::{CallId, ListenerJoin, RoomEnd};

/// What a bridge last said of a call's listener room. A call with no entry is one it is not in and may be asked
/// to join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    /// It is in the room, by this join.
    In(ListenerJoin),
    /// It is out by an end that joining again does not answer ([`RoomEnd::Replaced`], [`RoomEnd::Ended`]): not
    /// asked again until the call's session is registered again, or the bridge is replaced.
    Over,
}

/// What one connection's bridge has said of each call's listener room. A call's id is made here, from the text
/// the bridge's events and the sessions name it by: this is where that text is heard.
#[derive(Default)]
pub(super) struct Heard(HashMap<CallId, Said>);

impl Heard {
    /// The bridge said it is in `call`'s room, by `join`.
    pub(super) fn ready(&mut self, call: &str, join: ListenerJoin) {
        self.0.insert(CallId::from(call), Said::In(join));
    }

    /// The bridge said the room it joined for `call` as `join` ended. Whether that is the room the call was
    /// in: the end of an earlier one, said after the next was ready, changes nothing.
    pub(super) fn ended(&mut self, call: &str, join: ListenerJoin, end: RoomEnd) -> bool {
        if self.0.get(call) != Some(&Said::In(join)) {
            return false;
        }
        match end {
            RoomEnd::Lost | RoomEnd::Closed => {
                self.0.remove(call);
            }
            RoomEnd::Replaced | RoomEnd::Ended => {
                self.0.insert(CallId::from(call), Said::Over);
            }
        }
        true
    }

    /// `call`'s session was registered or ended: an end that kept its room from being asked for no longer
    /// does. Registered, the room is asked for again; ended, nothing wants it and there is nothing to keep.
    pub(super) fn session_changed(&mut self, call: &str) {
        if self.0.get(call) == Some(&Said::Over) {
            self.0.remove(call);
        }
    }

    /// What the bridge is owed for the calls in `wanted`: leaving each room it is in that no call wants, then
    /// joining each wanted call's room it has said nothing of. Each kind in the calls' order, so two passes
    /// over the same facts ask for the same thing first.
    pub(super) fn owed(&self, wanted: &HashSet<String>) -> Vec<Step> {
        let held = self.0.iter().filter(|(call, said)| matches!(said, Said::In(_)) && !wanted.contains(call.as_str()));
        let mut leave: Vec<&str> = held.map(|(call, _)| call.as_str()).collect();
        let mut join: Vec<&str> = wanted.iter().map(String::as_str).filter(|call| !self.0.contains_key(*call)).collect();
        leave.sort_unstable();
        join.sort_unstable();
        let leave = leave.into_iter().map(|call| Step::Leave(call.to_owned()));
        leave.chain(join.into_iter().map(|call| Step::Join(call.to_owned()))).collect()
    }
}

/// One thing the bridge is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Step {
    /// Leave the listener room of a call that no longer wants one.
    Leave(String),
    /// Join the listener room of a call that wants one.
    Join(String),
}

/// Why a step was not done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// No bridge to ask: it could not be started, or its connection ended before it answered. A connection that
    /// opens is said as a change, and what is owed is asked for then.
    NoBridge(String),
    /// Asked, and not done now: no server answered the bridge, or the bridge did not answer in time. It is
    /// asked again, no sooner than `after`.
    Unavailable { why: String, after: Duration },
    /// Asked and refused as asked: the same request gets the same answer.
    Rejected(String),
}

/// The listener rooms as their one asker sees them.
pub trait Rooms: Send + Sync + 'static {
    /// What the bridge is owed now.
    fn owed(&self) -> Vec<Step>;
    /// Ask the bridge for `step` and wait for its answer.
    fn settle(&self, step: &Step) -> Result<(), Refused>;
}

/// A second hearer of [`Changed`]: it has one.
#[derive(Debug, thiserror::Error)]
#[error("changes in the bridge's listener rooms already have their hearer")]
pub struct HearerTaken;

/// Said whenever what [`Rooms::owed`] answers may have changed: a session was registered or ended, a connection
/// opened or ended, a bridge said a room is ready or over. One hearer, the rooms' asker; said to nobody until
/// it is there.
#[derive(Default)]
pub(super) struct Changed(OnceLock<Box<dyn Fn() + Send + Sync>>);

impl Changed {
    pub(super) fn hear(&self, hearer: impl Fn() + Send + Sync + 'static) -> Result<(), HearerTaken> {
        self.0.set(Box::new(hearer)).map_err(|_| HearerTaken)
    }

    pub(super) fn say(&self) {
        if let Some(hearer) = self.0.get() {
            hearer();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The join of a call that has had one room.
    const JOIN: ListenerJoin = ListenerJoin(1);

    fn calls(wanted: &[&str]) -> HashSet<String> {
        wanted.iter().map(|call| call.to_string()).collect()
    }

    // what this catches: a room the bridge lost never asked for again (the call deaf and blind until its
    // session is registered again); a replaced or server-ended room joined again at once (two holders of one
    // identity taking the room from each other; a room its server deleted made anew with only the listener in
    // it); and a new bridge trusted to be in the rooms the last one was in.
    #[test]
    fn what_a_bridge_is_owed_follows_what_it_said_and_a_new_bridge_is_owed_every_wanted_room() {
        let wanted = calls(&["a", "b", "c", "d"]);
        let mut heard = Heard::default();
        for call in ["a", "b", "c", "d"] {
            heard.ready(call, JOIN);
        }
        assert_eq!(heard.owed(&wanted), vec![]);

        for (call, end) in [("a", RoomEnd::Lost), ("b", RoomEnd::Closed), ("c", RoomEnd::Replaced), ("d", RoomEnd::Ended)] {
            assert!(heard.ended(call, JOIN, end));
        }
        assert_eq!(heard.owed(&wanted), vec![Step::Join("a".into()), Step::Join("b".into())]);

        // the session registered again asks for the room an end had kept from being asked for
        heard.session_changed("c");
        assert_eq!(heard.owed(&calls(&["c", "d"])), vec![Step::Join("c".into())]);

        assert_eq!(
            Heard::default().owed(&wanted),
            vec![Step::Join("a".into()), Step::Join("b".into()), Step::Join("c".into()), Step::Join("d".into())]
        );
    }

    // what this catches: the bridge left in the room of a call that ended (a listener holding an empty room
    // open, and its tracks still forwarded), and a stop sent for a room the bridge already said is over.
    #[test]
    fn a_room_no_call_wants_is_left_once_and_before_any_join() {
        let mut heard = Heard::default();
        heard.ready("ended", JOIN);
        heard.ready("over", JOIN);
        heard.ended("over", JOIN, RoomEnd::Ended);
        let wanted = calls(&["new"]);
        assert_eq!(heard.owed(&wanted), vec![Step::Leave("ended".into()), Step::Join("new".into())]);

        // the bridge says the room it left closed, and the one it joined ready
        heard.ended("ended", JOIN, RoomEnd::Closed);
        heard.ready("new", JOIN);
        assert_eq!(heard.owed(&wanted), vec![]);
    }

    // what this catches: the end of a call's earlier room, said after its next one was ready, taken for the
    // end of the room it has now: that room asked for again while the bridge is in it, on every stop and
    // start of one call in a row.
    #[test]
    fn the_end_of_an_earlier_room_is_not_the_end_of_the_room_a_call_has_now() {
        let wanted = calls(&["call"]);
        let mut heard = Heard::default();
        heard.ready("call", ListenerJoin(1));
        heard.ready("call", ListenerJoin(2));
        assert!(!heard.ended("call", ListenerJoin(1), RoomEnd::Closed));
        assert_eq!(heard.owed(&wanted), vec![]);
        assert!(heard.ended("call", ListenerJoin(2), RoomEnd::Lost));
        assert_eq!(heard.owed(&wanted), vec![Step::Join("call".into())]);
    }
}
