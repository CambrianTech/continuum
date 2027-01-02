//! Who a call is made as, for a command that acts for the mind that called it and for no one else
//! (her record key, an entry she signs). Such a command never takes the node's own identity in her
//! place: a call that names no mind of this node is refused, so a call from a shell in her workspace
//! cannot sign, or answer, as the node.

use super::{Category, Ctx, NextMoves, NoMove, Refusal, RefusalCause};
use crate::identity::PeerId;
use crate::routing::auth_policy::CallerSource;

/// Why a call is not a mind of this node calling as herself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NotHerself {
    /// The dispatch carried no caller: a command line, or the node's own code.
    #[error("this call was made as no one: it is yours only when you make it from your own tools")]
    NoCaller,
    /// The caller is not a mind this node hosts: a socket nobody signed, an observer of someone
    /// else's screen, a peer of another node, or this node's own code.
    #[error("this is done for a mind by the node she lives on, and the caller is not one of this node's minds")]
    NotAMindHere,
}

impl RefusalCause for NotHerself {
    fn category(&self) -> Category {
        Category::Denied
    }
}

impl From<NotHerself> for super::CommandError {
    fn from(not: NotHerself) -> Self {
        Refusal::new(not, NextMoves::None(NoMove::CalledAsNoOne)).into()
    }
}

impl Ctx {
    /// The mind this call is made as: a resident of this node acting through her own tools. Only the
    /// local spawn path mints that caller, so no socket and no remote peer can present it.
    pub fn herself(&self) -> Result<PeerId, NotHerself> {
        let caller = self.caller.as_ref().ok_or(NotHerself::NoCaller)?;
        match caller.source {
            CallerSource::LocalPersona => Ok(PeerId::from_uuid(caller.peer_id.as_uuid())),
            CallerSource::Local | CallerSource::Airc | CallerSource::Tcp | CallerSource::Ws | CallerSource::PositronObserver { .. } => {
                Err(NotHerself::NotAMindHere)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::CallerIdentity;

    fn called_by(caller: Option<CallerIdentity>) -> Ctx {
        Ctx { caller, ..Ctx::default() }
    }

    // what this catches: a resident's shell call to `code/record/key` on the M5 (2027-01-02) carried no
    // caller and was answered with the NODE's id and key, because the acting resolver falls back to the
    // operator. Only a mind of this node, through her own tools, is herself; everyone else is refused.
    #[test]
    fn only_a_mind_of_this_node_calling_through_her_own_tools_is_herself() {
        let her = PeerId::from_uuid(uuid::Uuid::from_u128(7));
        let mind = called_by(Some(CallerIdentity::local_persona(PeerId::from_uuid(her.as_uuid()))));
        assert_eq!(mind.herself().map(|who| who.as_uuid()), Ok(her.as_uuid()));
        // each mind is herself and never another: two residents, two answers
        let another = uuid::Uuid::from_u128(8);
        let second = called_by(Some(CallerIdentity::local_persona(PeerId::from_uuid(another))));
        assert_eq!(second.herself().map(|who| who.as_uuid()), Ok(another));

        assert_eq!(called_by(None).herself().map(|who| who.as_uuid()), Err(NotHerself::NoCaller));
        // the socket nobody signed: present, nil, and what the acting resolver hands to the operator
        let unsigned = CallerIdentity::ws(PeerId::from_uuid(uuid::Uuid::nil()));
        assert!(unsigned.is_anonymous_socket());
        assert_eq!(called_by(Some(unsigned)).herself().map(|who| who.as_uuid()), Err(NotHerself::NotAMindHere));
        let others = [
            CallerIdentity::local(PeerId::from_uuid(her.as_uuid())),
            CallerIdentity::airc(PeerId::from_uuid(her.as_uuid())),
            CallerIdentity::tcp(PeerId::from_uuid(her.as_uuid())),
            CallerIdentity::ws(PeerId::from_uuid(her.as_uuid())),
            CallerIdentity::positron_observer(PeerId::from_uuid(her.as_uuid()), "observer".into()),
        ];
        for other in others {
            assert_eq!(called_by(Some(other)).herself().map(|who| who.as_uuid()), Err(NotHerself::NotAMindHere));
        }
    }
}
