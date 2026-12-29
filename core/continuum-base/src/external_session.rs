//! An external session's identity in the engine (DRIVER-GATEWAY.md, "G2: an external session"): a driver that is
//! not one of our minds (Claude Code, Hermes, opencode, a report agent) keeping its own context warm between calls.
//!
//! One fact, made once at the gateway from who is calling and the opaque id that caller supplied, and carried to the
//! engine as a key. It lives at the floor so the gateway makes it and the engine keys by it without either importing
//! the other. It is never made from a prompt's content, never a resident's id, and carries neither the model nor
//! the genes: the engine's driver composes those into its cache identity itself.

use uuid::Uuid;

/// The namespace every external session key is made in. Fixed: changing it orphans every warm external context.
const NAMESPACE: Uuid = Uuid::from_bytes([
    0x65, 0x78, 0x74, 0x2d, 0x73, 0x65, 0x73, 0x73, 0x69, 0x6f, 0x6e, 0x2d, 0x6b, 0x65, 0x79, 0x31,
]);

/// Who is calling: the digest of what authenticated them (a bearer token's subject, or the capability the gateway
/// minted for a loopback caller). A digest, so the secret itself is never carried or logged past the gateway.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Principal([u8; 32]);

impl Principal {
    pub const fn from_digest(digest: [u8; 32]) -> Self {
        Self(digest)
    }
}

/// The session a caller named: the digest of the opaque id it supplied. Fixed width, so where the principal ends and
/// the session begins is never a question of what a caller put in its label.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionId([u8; 32]);

impl SessionId {
    pub const fn from_digest(digest: [u8; 32]) -> Self {
        Self(digest)
    }
}

/// What the engine keys an external session's context by. Made only by [`ExternalKey::of`]: the same label from two
/// principals is two keys, and two labels from one principal are two keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ExternalKey(Uuid);

impl ExternalKey {
    pub fn of(principal: &Principal, session: &SessionId) -> Self {
        let mut scoped = [0u8; 64];
        let (who, which) = scoped.split_at_mut(32);
        who.copy_from_slice(&principal.0);
        which.copy_from_slice(&session.0);
        Self(Uuid::new_v5(&NAMESPACE, &scoped))
    }

    /// The id the engine runs this session's turns and keeps its context under: in a keyspace of its own, so it is
    /// never a resident's id, a mind room's, or another session's.
    pub fn id(&self) -> Uuid {
        self.0
    }
}

// Neither prints what it was made from: a principal is derived from a credential.
impl std::fmt::Debug for Principal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Principal(..)")
    }
}

impl std::fmt::Debug for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionId(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: two callers reaching one context by choosing the same label, one caller's two sessions
    // collapsing into one, or the pair's halves being exchangeable (a principal digest presented as a session).
    #[test]
    fn a_key_is_one_principals_one_session() {
        let (alice, bob) = (Principal::from_digest([1; 32]), Principal::from_digest([2; 32]));
        let (first, second) = (SessionId::from_digest([1; 32]), SessionId::from_digest([2; 32]));
        let key = ExternalKey::of(&alice, &first);
        assert_eq!(key, ExternalKey::of(&alice, &first), "the same caller and session is the same key on every call");
        assert_ne!(key, ExternalKey::of(&bob, &first), "the same label from another principal is another session");
        assert_ne!(key, ExternalKey::of(&alice, &second), "another label from the same principal is another session");
        assert_ne!(ExternalKey::of(&alice, &second), ExternalKey::of(&bob, &first), "the halves are not exchangeable");
        assert!(!format!("{alice:?}{first:?}").contains('1'), "neither prints its digest");
    }
}
